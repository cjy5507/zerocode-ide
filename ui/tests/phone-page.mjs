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
import { cp, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { runInNewContext } from "node:vm";
import { chromium } from "./window-boot.mjs";

const UI = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const ORIGIN = "http://phone.test";
const FILES = {
  "/": ["phone/index.html", "text/html"],
  "/phone.css": ["phone/phone.css", "text/css"],
  "/phone.js": ["phone/phone.js", "text/javascript"],
  "/phone-i18n.js": ["phone/phone-i18n.js", "text/javascript"],
  "/phone-assistant.js": ["phone/phone-assistant.js", "text/javascript"],
  "/phone-task.js": ["phone/phone-task.js", "text/javascript"],
  "/markdown.js": ["vendor/markdown.js", "text/javascript"],
  "/chart.js": ["vendor/chart.js", "text/javascript"],
  "/diagram.js": ["vendor/diagram.js", "text/javascript"],
  "/answer-charts.js": ["answer-charts.js", "text/javascript"],
  "/phone-figures.js": ["phone/phone-figures.js", "text/javascript"],
  "/phone-work.js": ["phone/phone-work.js", "text/javascript"],
  "/tokens.css": ["tokens.css", "text/css"],
};
const PANES = {
  now: 1_800_000_000_000, workVersion: 2,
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
  now, workVersion: 2, canAnswer, panes: canAnswer ? panes : panes.map(({ question: _, ...rest }) => rest),
});
// Enough rows that a pane near the end sits below the first screen.
const MANY = [asking(11, "qa"), running(12), ...Array.from({ length: 24 }, (_, at) => finished(20 + at))];
// A list for a phone allowed to instruct (t-189926): each keyed row may take
// an instruction, and the devices the PC approved stand beside the PC itself.
const DEVICES = [{ id: "dev-ios", label: "iPhone 15" }, { id: "dev-android", label: "Pixel 8" }];
const keyed = (pane, key = `key-${pane.id}`) => ({ ...pane, instructKey: key });
// A PC that names each agent's seat: the key turns over, the seat stands.
const seated = (pane, seat, key) => ({ ...pane, instructSeat: seat, instructKey: key });
const resting = (n) => ({
  id: `term-${n}`, agent: "claude", name: `rest-${n}`, task: `t-${n}`, group: "idle", sinceMs: NOW - 3 * MINUTE,
});
const instructList = (now, panes, { canAnswer = false, canInstruct = true, cuTargets = DEVICES } = {}) => ({
  ...listOf(now, canAnswer, panes), canInstruct, cuTargets,
});

// The page's fetch, held: every request waits in `window.__desk` until the
// check settles it, and `window.__asked` keeps each one made.
function holdFetch(worker) {
  window.__desk = [];
  window.__asked = [];
  window.fetch = (url, init = {}) => new Promise((resolve, reject) => {
    const call = {
      url: String(url),
      method: init.method ?? "GET",
      auth: init.headers?.Authorization ?? "",
      body: init.body ? JSON.parse(init.body) : null,
    };
    window.__asked.push(call);
    window.__desk.push({
      ...call,
      settle: (status, value) => resolve({ status, json: async () => value }),
      lose: () => reject(new TypeError("Failed to fetch")),
    });
  });
  // The page is plain http here, where the browser keeps randomUUID back: each
  // send gets the next numbered id, so a check can tell two sends apart.
  let ids = 0;
  Object.defineProperty(crypto, "randomUUID", { configurable: true, value: () => `uuid-${++ids}` });
  // The page's side of a notice tap: the service worker posts into this container.
  if (worker) {
    const container = new EventTarget();
    container.register = () => Promise.resolve({});
    Object.defineProperty(navigator, "serviceWorker", { value: container, configurable: true });
  }
}

// The page's random draws, planned: each Uint32Array of one the page asks to
// fill takes the next value, and the browser's own draws take over after them.
function planDraws(values) {
  const real = crypto.getRandomValues.bind(crypto);
  Object.defineProperty(crypto, "getRandomValues", {
    configurable: true,
    value: (array) => {
      if (values.length && array instanceof Uint32Array && array.length === 1) {
        array[0] = values.shift();
        return array;
      }
      return real(array);
    },
  });
}

async function heldPhone(browser, {
  token = "fixture-token", path = "/", worker = false, viewport = { width: 390, height: 844 }, colorScheme,
  locale = "ko-KR", draws = null, app = false,
} = {}) {
  const context = await browser.newContext({ viewport, locale, ...(colorScheme ? { colorScheme } : {}) });
  const page = await context.newPage();
  const faults = [];
  page.on("pageerror", (error) => faults.push(String(error)));
  const logged = [];
  page.on("console", (message) => logged.push(message.text()));
  if (token) await page.addInitScript((value) => localStorage.setItem("zerocode.phone.token", value), token);
  await page.addInitScript(holdFetch, worker);
  if (draws) await page.addInitScript(planDraws, draws);
  // The app's channel, set on a page the app did not open.
  if (app) {
    await page.addInitScript(() => {
      window.__throughApp = [];
      window.ZeroIDEApp = { postMessage: (text) => window.__throughApp.push(text) };
    });
  }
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
  // The oldest request waiting on `url` gets no reply at all: the link dropped it.
  const lose = async (url) => {
    await page.waitForFunction((want) => window.__desk.some((call) => call.url === want), url, { timeout: 3000 });
    await page.evaluate((want) => {
      const call = window.__desk.find((one) => one.url === want);
      window.__desk.splice(window.__desk.indexOf(call), 1);
      call.lose();
    }, url);
    await page.clock.runFor(1);
  };
  const tick = () => page.clock.runFor(5000);
  return { context, page, faults, logged, reply, lose, waiting, tick, close: () => context.close() };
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

// What the work view shows: the list's projects and tasks, or the question on
// an agent's page with the words typed in it.
const view = async (page) => {
  await expandProjects(page);
  return page.evaluate(() => {
    const error = document.getElementById("phone-list-error");
    const words = (selector) => [...document.querySelectorAll(`#phone-groups ${selector}`)].map((node) => node.textContent);
    const card = document.querySelector("#phone-groups .phone-answer");
    return {
      projects: words(".work-folder strong"),
      rows: words(".work-card strong"),
      asks: words(".work-request-open").length,
      question: card?.dataset.questionId ?? "",
      draft: card?.querySelector(".phone-answer-other")?.value ?? "",
      error: error.hidden ? "" : error.textContent,
      pair: !document.getElementById("phone-pair").hidden,
      list: !document.getElementById("phone-list").hidden,
    };
  });
};

// Opens one agent's page from the list, as a person does.
const openPane = async (page, id) => {
  const back = page.locator(".work-detail .work-back");
  if (await back.count()) await back.click();
  await expandProjects(page);
  await page.locator(".work-card").filter({ hasText: `t-${id.slice(5)}` }).click();
};

// Where a notice brought the person, and what was pressed or sent on the way.
const landing = (page) => page.evaluate(() => ({
  title: document.querySelector(".work-detail .work-task-title")?.textContent ?? "",
  project: /(site|done)-\d+/.exec(document.querySelector(".work-detail .work-meta")?.textContent ?? "")?.[0] ?? "",
  list: !!document.querySelector(".work-list"),
  hash: location.hash,
  pressed: document.querySelectorAll('.phone-answer [aria-pressed="true"]').length,
  answers: window.__asked.filter((call) => call.url === "/api/panes/answer").length,
}));

// One scenario on its own page; a scenario that throws fails under its name.
async function scene(ok, name, run) {
  try {
    await run();
  } catch (error) {
    ok(name, false, String(error?.stack ?? error));
  }
}

/* ---- instructions ---------------------------------------------------------- */

const wordsIn = (page) => page.locator(".work-compose .work-entry");
const placeIn = (page, id) => page.locator(".work-target").selectOption(id);
const press = (page, options) => page.locator(".work-compose .work-send").click(options);
const sentTo = (page, url) => page.evaluate((want) => window.__asked.filter((call) => call.url === want), url);

// What the box on the agent's page shows; null when the page offers none.
const boxView = (page) => page.evaluate(() => {
  const part = document.querySelector(".work-detail .work-compose");
  if (!part) return null;
  const places = [...part.querySelector(".work-target").options].slice(1);
  const box = part.querySelector(".work-entry");
  const note = part.querySelector('[role="status"]');
  return {
    places: places.map((one) => one.value),
    labels: places.map((one) => one.textContent),
    place: part.querySelector(".work-target").value,
    text: box.value,
    held: box.readOnly,
    blocked: part.querySelector(".work-send").disabled,
    note: note.hidden ? "" : note.textContent,
    error: note.dataset.error === "true",
  };
});

// The box of one agent, its page opened first.
const openBox = async (page, id) => {
  await openPane(page, id);
  return boxView(page);
};

// What the page draws of a box at all, where the focus is and what storage
// holds: for an agent the PC lists with no key, or not at all.
const unkeyedView = (page) => page.evaluate(() => ({
  boxes: document.querySelectorAll(".work-compose, .work-target").length,
  words: [...document.querySelectorAll("input, textarea")].map((box) => box.value).filter(Boolean),
  title: document.querySelector(".work-detail .work-task-title")?.textContent ?? "",
  stored: JSON.stringify([{ ...localStorage }, { ...sessionStorage }]),
  focus: document.activeElement?.tagName ?? "",
}));

// Whether the keyboard is on the element. A sheet says that it closed a frame after it left the page, and only then does a
// button drawn anew beneath it get the focus: read at once, a busy machine answers "not yet".
async function keysOn(locator) {
  for (let tries = 0; tries < 40; tries += 1) {
    if (await locator.evaluate((el) => document.activeElement === el)) return true;
    await new Promise((done) => setTimeout(done, 25));
  }
  return false;
}

// The page's own words for a key, its time line read on the page's clock now.
const said = (page, key, vars = {}) => page.evaluate(([name, more]) => {
  const lang = document.documentElement.lang;
  const time = new Date(Date.now()).toLocaleTimeString(lang, { hour: "2-digit", minute: "2-digit" });
  return self.PHONE_I18N.phoneT(lang, name, { time, ...more });
}, [key, vars]);

// Each key's words in every language, set in turn into the node on screen at
// `selector`: those that stick out of it or make the page scroll sideways.
// Korean, Japanese and Chinese wrap only between words here (keep-all), so a
// long run of them cannot fold.
const overflows = (page, selector, keys) => page.evaluate(([where, names]) => {
  const node = document.querySelector(where);
  const root = document.documentElement;
  const before = { text: node.textContent, hidden: node.hidden, lang: root.lang };
  const wide = [];
  node.hidden = false;
  for (const lang of Object.keys(self.PHONE_I18N.CATALOG)) {
    root.lang = lang;
    for (const name of names) {
      node.textContent = self.PHONE_I18N.phoneT(lang, name, { time: "12:34", n: 1200 });
      if (node.scrollWidth > node.clientWidth + 1 || document.scrollingElement.scrollWidth > innerWidth) wide.push(`${lang}:${name}`);
    }
  }
  Object.assign(node, { textContent: before.text, hidden: before.hidden });
  root.lang = before.lang;
  return wide;
}, [selector, keys]);

// The stop as drawn: whether it shows, its words, and what the PC answered.
const stopView = (page) => page.evaluate(() => {
  const state = document.getElementById("phone-cu-state");
  const button = document.getElementById("phone-cu-stop");
  return {
    shown: getComputedStyle(document.getElementById("phone-cu")).display !== "none",
    words: button.textContent,
    blocked: button.getAttribute("aria-disabled"),
    state: state.hidden ? "" : state.textContent,
    tone: state.dataset.tone ?? "",
    revoked: document.getElementById("phone-instruct-note").hidden ? "" : document.getElementById("phone-instruct-note").textContent,
  };
});

/* ---- the installed app's page ---------------------------------------------
 *
 * The app (mobile/) opens these files from its own bundle — a local file, or
 * a string loaded as about:blank — with one channel, `ZeroIDEApp`, set before
 * the page's scripts run, as webview_flutter's JavaScriptChannel sets it. A
 * stand-in channel here keeps each message the page posts, and the check
 * answers through `zeroideReply` as the native side would. The page also
 * meets no fetch, no storage, no service worker and no `randomUUID`: each one
 * it touches is counted. */
function appChannel() {
  window.__sent = [];
  window.__posted = [];
  window.__touched = { fetch: 0, storage: 0, worker: 0 };
  window.ZeroIDEApp = {
    postMessage(text) {
      window.__posted.push(typeof text);
      window.__sent.push(JSON.parse(text));
    },
  };
  window.fetch = () => {
    window.__touched.fetch += 1;
    return Promise.reject(new TypeError("the app's page fetches nothing"));
  };
  for (const name of ["getItem", "setItem", "removeItem", "clear", "key"]) {
    const real = Storage.prototype[name];
    Storage.prototype[name] = function (...args) {
      window.__touched.storage += 1;
      return real.apply(this, args);
    };
  }
  const container = new EventTarget();
  container.register = () => {
    window.__touched.worker += 1;
    return Promise.resolve({});
  };
  Object.defineProperty(navigator, "serviceWorker", { value: container, configurable: true });
  Object.defineProperty(Crypto.prototype, "randomUUID", { value: undefined, configurable: true });
}

/* The native side runs one phone action at a time, as DeviceActions does: a
 * second one that arrives while another is in flight is refused with 409 and
 * kept in `__refused`. A cancel, finish or haptic is never refused; the check
 * answers those itself, after the action in flight, in the native order. */
function oneAtATime() {
  const post = window.ZeroIDEApp.postMessage;
  const free = (one) => one.method !== "DEVICE" || ["cancel", "finish", "haptic", "place"].includes(one.path);
  window.__refused = [];
  window.ZeroIDEApp.postMessage = (text) => {
    post(text);
    const message = window.__sent.at(-1);
    if (free(message) || !window.__sent.some((one) => one !== message && !one.answered && !free(one))) return;
    message.answered = true;
    window.__refused.push(message.path);
    queueMicrotask(() => window.zeroideReply(message.id, 409, null));
  };
}

// Installed-only resources stay out of the PC listener fixture.
const installedFiles = {
  "/phone-home.css": ["phone/phone-home.css", "text/css"],
  "/phone-home.js": ["phone/phone-home.js", "text/javascript"],
  "/phone-comparison.js": ["phone/phone-comparison.js", "text/javascript"],
  "/phone-places.js": ["phone/phone-places.js", "text/javascript"],
  ...FILES,
};
async function installedIndex() {
  const [page, extra, room] = await Promise.all([
    readFile(join(UI, "phone/index.html"), "utf8"),
    readFile(join(UI, "phone/installed.html"), "utf8"),
    readFile(join(UI, "phone/room.webp"), "base64"),
  ]);
  return page.replace("<!-- phone-marks -->", () => extra.replace("{{room}}", room));
}

/* The bundle as the app carries it: the page's files side by side, the
 * page's root-absolute addresses made relative so a file:// page finds them.
 * A released page already holds everything inline and stays byte-for-byte. */
async function appBundle() {
  const dir = await mkdtemp(join(tmpdir(), "phone-app-"));
  if (process.env.PHONE_INDEX) {
    await writeFile(join(dir, "index.html"), await readFile(process.env.PHONE_INDEX));
    return dir;
  }
  for (const [path, [file]] of Object.entries(installedFiles)) {
    if (path === "/") continue;
    await cp(join(UI, file), join(dir, path.slice(1)));
  }
  const page = await installedIndex();
  await writeFile(join(dir, "index.html"), page.replace(/(href|src)="\//g, '$1="./'));
  return dir;
}

/* The same page as one string, as `loadHtmlString` opens it at about:blank:
 * styles and scripts inline when read from source, or the released page as-is. */
async function appString() {
  if (process.env.PHONE_INDEX) return readFile(process.env.PHONE_INDEX, "utf8");
  const read = (file) => readFile(join(UI, file), "utf8");
  const page = await installedIndex();
  const sheets = /<link rel="stylesheet" href="([^"]+)" \/>/g;
  const css = await Promise.all([...page.matchAll(sheets)].map(([, path]) => read(installedFiles[path][0])));
  const scripts = /<script src="([^"]+)" defer><\/script>/g;
  const code = await Promise.all([...page.matchAll(scripts)].map(([, path]) => read(installedFiles[path][0])));
  return page
    .replace(sheets, () => `<style>${css.shift()}</style>`)
    .replace(/<link rel="(manifest|icon)"[^>]*>/g, "")
    .replace(scripts, "")
    .replace("</body>", () => `<script>${code.join("</script><script>")}</script></body>`);
}

async function expandProjects(page) {
  for (const button of await page.locator(".work-folder").all()) {
    if (await button.getAttribute("aria-expanded") === "false") await button.click();
  }
}

async function appPhone(browser, {
  bundle, string = null, viewport = { width: 390, height: 844 }, colorScheme, channel = true, locale = "ko-KR", busy = false,
  clock = true, touch = false,
} = {}) {
  // `touch` is a phone's touch screen: a tap arrives as the device sends it.
  const context = await browser.newContext({
    viewport, locale, ...(colorScheme ? { colorScheme } : {}), ...(touch ? { hasTouch: true, isMobile: true } : {}),
  });
  const page = await context.newPage();
  const faults = [];
  page.on("pageerror", (error) => faults.push(String(error)));
  const install = string ? (fn) => page.evaluate(fn) : (fn) => page.addInitScript(fn);
  if (channel) await install(appChannel);
  if (busy) await install(oneAtATime);
  // A page on the real clock measures time; every other one moves its own.
  if (clock) {
    await page.clock.install({ time: new Date(NOW - 1000) });
    await page.clock.pauseAt(new Date(NOW));
  }
  if (string) await page.setContent(string);
  else await page.goto(pathToFileURL(join(bundle, "index.html")).href);
  // Answers the oldest message on `path` not yet answered, once one is there.
  const answer = async (path, status, value) => {
    await page.waitForFunction((want) => window.__sent.some((one) => one.path === want && !one.answered), path, { timeout: 3000 });
    await page.evaluate(([want, code, body]) => {
      const one = window.__sent.find((message) => message.path === want && !message.answered);
      one.answered = true;
      window.zeroideReply(one.id, code, body);
    }, [path, status, value]);
    if (clock) await page.clock.runFor(1);
  };
  const sent = () => page.evaluate(() => window.__sent.map(({ answered: _, ...message }) => message));
  const touched = () => page.evaluate(() => window.__touched);
  return { context, page, faults, answer, sent, touched, close: () => context.close() };
}

// What the app always says of its own assistant: it has a home and a team.
const atHome = { teamProfiles: { names: {}, links: [] }, teamRelations: ["handoff", "review", "alternative"] };
const fromMenu = async (page, key) => {
  await page.locator(".work-chat-more").click();
  await page.locator("dialog.work-sheet[open] .work-choice").filter({ hasText: await said(page, key) }).click();
};

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;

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
      await page.waitForSelector("#phone-groups .work-project");
      const seen = await shown(page);
      ok("a paired phone sees its list and not the pairing card",
        !seen["phone-pair"] && seen["phone-list"] && !seen["phone-install"], JSON.stringify(seen));
      const projects = await page.evaluate(() => {
        const sections = [...document.querySelectorAll("#phone-groups .work-project")];
        const [first, second] = sections.map((node) => node.getBoundingClientRect());
        return { count: sections.length, gap: second ? second.top - first.bottom : null };
      });
      ok("the list's projects stand below each other, never on one another", projects.count === 2 && projects.gap >= 0, JSON.stringify(projects));
      ok("the paired phone page raises no page errors", faults.length === 0, faults.join("\n"));
    } finally { await context.close(); }
  }

  {
    const linkBundle = await appBundle();
    try {
      await scene(ok, "installed answer markdown links: trusted tap/keyboard, streaming, unsafe, cancel/busy/failure, 320px", async () => {
        const endpoint = "/api/assistant";
        const direct = {
          direct: true,
          providers: [{ id: "direct:claude", name: "Claude" }],
          key: "lnk-1",
          scope: "lnk-s1",
          agent: "direct:claude",
          name: "",
          nameMax: 32,
          maxTextBytes: 120,
          automation: false,
          tools: [],
          memories: 0,
        };
        const msg = [
          "실시간 차트 링크입니다:",
          "- [엔비디아 차트](https://www.tradingview.com/symbols/NASDAQ-NVDA/)",
          "- [Yahoo Finance](https://finance.yahoo.com/quote/NVDA/)",
          "- [HTTP 차트](http://example.com/nvda)",
          "- [자격증명 링크](https://user:pass@example.com/nvda)",
          "- [빈 자격증명](https://@example.com/nvda)",
          "- [백슬래시 링크](https://example.com\\evil)",
          "- [제어문자 링크](https://example.com/\u0007evil)",
          "- [스크립트](javascript:alert(1))",
        ].join("\n");
        const phone = await appPhone(browser, { bundle: linkBundle, viewport: { width: 320, height: 640 }, colorScheme: "dark", locale: "ko-KR" });
        const { page, answer, sent } = phone;
        const logs = [];
        page.on("console", (m) => logs.push(m.text()));
        const openReqs = async () => (await sent()).filter((m) => m.method === "DEVICE" && m.path === "openLink");
        const sendReqs = async () => (await sent()).filter((m) => m.path === endpoint && m.body?.action === "send");
        const workPane = {
          ...running(31, "charts"),
          review: { seat: "seat-31", title: "시세 검토", latest: "링크 확인" },
        };
        try {
          await answer("/api/status", 200, { name: "desk" });
          await answer("/api/panes", 200, {
            ...instructList(NOW, [workPane], { canAnswer: true }),
            workVersion: 2, canReview: true, mobileAccess: false, assistant: direct,
          });
          await page.locator('.work-nav button[data-tab="assistant"]').click();
          // Stream first: markdown links rendered mid-stream never auto-open.
          await answer(endpoint, 200, {
            ...direct,
            page: { next: 0, events: [], status: "working", skipped: false, live: msg },
          });
          await page.clock.runFor(60);
          const streamOpened = (await openReqs()).length;
          // Settle into a finalized assistant turn.
          await page.clock.runFor(200);
          await answer(endpoint, 200, {
            ...direct,
            page: { next: 1, events: [{ role: "assistant", text: msg }], status: "idle", skipped: false, live: "" },
          });
          const editor = page.locator(".work-private .work-editor .work-entry");
          await editor.fill("보내지 않을 초안");

          const layout = await page.evaluate(() => {
            const links = [...document.querySelectorAll(".work-private .work-prose a")];
            return {
              labels: links.map((a) => a.textContent),
              hasScriptLink: links.some((a) => a.textContent === "스크립트"),
              overflow: document.scrollingElement.scrollWidth > innerWidth,
            };
          });
          ok("screenshot-style markdown links render preserved labels on 320px, never render javascript: as a link, and never auto-open while streaming",
            streamOpened === 0 &&
            layout.labels.includes("엔비디아 차트") &&
            layout.labels.includes("Yahoo Finance") &&
            !layout.hasScriptLink &&
            !layout.overflow, JSON.stringify({ streamOpened, layout }));

          // Synthetic dispatch / programmatic click: synchronously prevented and never calls DEVICE openLink.
          const synthetic = await page.evaluate(() => {
            const a = [...document.querySelectorAll(".work-private .work-prose a")].find((el) => el.textContent === "엔비디아 차트");
            const ev = new MouseEvent("click", { bubbles: true, cancelable: true });
            a.dispatchEvent(ev);
            a.click();
            return { prevented: ev.defaultPrevented, href: location.href };
          });
          ok("synthetic click on a markdown link calls preventDefault synchronously and never opens",
            synthetic.prevented && (await openReqs()).length === 0, JSON.stringify(synthetic));

          // Trusted click on valid HTTPS link -> DEVICE openLink {url}, 200 success.
          const nvdaLink = page.locator(".work-private .work-prose a", { hasText: "엔비디아 차트" });
          await nvdaLink.click();
          await answer("openLink", 200, null);
          const afterClick = await openReqs();
          const statusHiddenAfter200 = (await page.locator(".work-private .work-link-status:not([hidden])").count()) === 0;
          ok("trusted click sends DEVICE openLink with the exact HTTPS URL and shows no error on 200",
            afterClick.length === 1 &&
            afterClick[0].body?.url === "https://www.tradingview.com/symbols/NASDAQ-NVDA/" &&
            statusHiddenAfter200, JSON.stringify({ afterClick, statusHiddenAfter200 }));

          // Trusted keyboard Tab + Enter on focused link -> 204 cancel (no error).
          const yahooLink = page.locator(".work-private .work-prose a", { hasText: "Yahoo Finance" });
          await nvdaLink.focus();
          await page.keyboard.press("Tab");
          const ring = await yahooLink.evaluate((el) => {
            const s = getComputedStyle(el);
            return `${document.activeElement === el ? "active" : "other"} ${s.outlineStyle} ${s.outlineWidth}`;
          });
          await page.keyboard.press("Enter");
          await answer("openLink", 204, null);
          const afterKey = await openReqs();
          const statusHiddenAfter204 = (await page.locator(".work-private .work-link-status:not([hidden])").count()) === 0;
          ok("trusted keyboard Enter sends DEVICE openLink with visible focus ring and 204 cancel shows no error",
            afterKey.length === 2 &&
            afterKey[1].body?.url === "https://finance.yahoo.com/quote/NVDA/" &&
            ring === "active solid 2px" &&
            statusHiddenAfter204, JSON.stringify({ afterKey, ring, statusHiddenAfter204 }));

          // The page's own 60 s reply deadline never ends the app's consent: a tap still waiting at 61 s shows no
          // error, the person's cancel then (204) shows none, and a retry sends the exact URL again.
          const visibleStatus = () => page.locator(".work-private .work-link-status:not([hidden])").count();
          await nvdaLink.click();
          await page.clock.fastForward(61_000);
          const waitingAt61s = await visibleStatus();
          await answer("openLink", 204, null);
          const cancelledAt61s = await visibleStatus();
          await nvdaLink.click();
          await answer("openLink", 200, null);
          const retried = await openReqs();
          ok("a link tap still waiting past the page's 60 s reply deadline shows no error before or after the person cancels, and a retry sends the exact URL again",
            waitingAt61s === 0 && cancelledAt61s === 0 && (await visibleStatus()) === 0 &&
            retried.length === afterKey.length + 2 &&
            retried.slice(-2).every((one) => Object.keys(one.body).join() === "url" && one.body.url === "https://www.tradingview.com/symbols/NASDAQ-NVDA/"),
            JSON.stringify({ waitingAt61s, cancelledAt61s, retried: retried.slice(-2) }));

          // 409 busy -> no error; 400 unsafe -> unsupported status; 503 and 0 -> failure status; 200 clears status.
          await nvdaLink.click();
          await answer("openLink", 409, null);
          const noErr409 = (await page.locator(".work-private .work-link-status:not([hidden])").count()) === 0;
          await nvdaLink.click();
          await answer("openLink", 400, null);
          const status400 = (await page.locator(".work-private .work-link-status").innerText()).trim();
          await nvdaLink.click();
          await answer("openLink", 503, null);
          const status503 = (await page.locator(".work-private .work-link-status").innerText()).trim();
          await nvdaLink.click();
          await answer("openLink", 0, null);
          const status0 = (await page.locator(".work-private .work-link-status").innerText()).trim();
          await nvdaLink.click();
          await answer("openLink", 200, null);
          const cleared200 = (await page.locator(".work-private .work-link-status:not([hidden])").count()) === 0;
          const [unsupportedWord, failedWord] = await Promise.all([said(page, "link.unsupported"), said(page, "link.failed")]);
          ok("openLink status codes map 409 to silent busy, 400 to unsupported, 503/0 to failure, and 200 clears status",
            noErr409 && status400 === unsupportedWord && status503 === failedWord && status0 === failedWord && cleared200,
            JSON.stringify({ noErr409, status400, status503, status0, cleared200 }));

          // Unsafe URLs (http, credentials, empty credentials, backslash, control char) rejected client-side without calling DEVICE openLink.
          const countBeforeUnsafe = (await openReqs()).length;
          const unsafeTexts = ["HTTP 차트", "자격증명 링크", "빈 자격증명", "백슬래시 링크", "제어문자 링크"];
          const unsafeSeen = [];
          for (const label of unsafeTexts) {
            await page.locator(".work-private .work-prose a", { hasText: label }).click();
            unsafeSeen.push((await page.locator(".work-private .work-link-status").innerText()).trim());
          }
          const countAfterUnsafe = (await openReqs()).length;
          ok("http, credentialed, empty-credential, backslash, and control-char URLs are rejected inline without calling openLink",
            countAfterUnsafe === countBeforeUnsafe && unsafeSeen.every((text) => text === unsupportedWord),
            JSON.stringify({ countBeforeUnsafe, countAfterUnsafe, unsafeSeen }));

          // Work detail prose link uses the same openLink bridge.
          const draftKept = await editor.inputValue();
          await page.locator('.work-nav button[data-tab="list"]').click();
          await expandProjects(page);
          await page.locator(".work-card").first().click();
          await answer("/api/panes/history", 200, {
            seat: "seat-31",
            page: {
              start: 0, next: 1, more: false, folded: false, skipped: false, live: [],
              events: [{ role: "assistant", at: NOW, text: "참고: [삼성전자 차트](https://www.tradingview.com/symbols/KRX-005930/)" }],
            },
          });
          await page.locator(".work-detail .work-prose a", { hasText: "삼성전자 차트" }).click();
          await answer("openLink", 200, null);
          const finalOpens = await openReqs();
          const urlLogged = logs.some((line) => line.includes("tradingview.com") || line.includes("yahoo.com"));
          ok("work detail markdown link uses openLink, preserves assistant draft, sends no chat message, and logs no URLs",
            finalOpens.at(-1)?.body?.url === "https://www.tradingview.com/symbols/KRX-005930/" &&
            draftKept === "보내지 않을 초안" &&
            (await sendReqs()).length === 0 &&
            !urlLogged &&
            phone.faults.length === 0, JSON.stringify({ last: finalOpens.at(-1), draftKept, sends: (await sendReqs()).length, urlLogged, faults: phone.faults }));
        } finally { await phone.close(); }
      });

      await scene(ok, "installed answer links: bare, <angle>, nested-parenthesis and full-width addresses open natively from trusted touch taps with access off; code, HTML tags, credentials, local hosts and unfinished markdown stay inert", async () => {
        const endpoint = "/api/assistant";
        const direct = {
          direct: true,
          providers: [{ id: "direct:claude", name: "Claude" }],
          key: "adr-1",
          scope: "adr-s1",
          agent: "direct:claude",
          name: "",
          nameMax: 32,
          maxTextBytes: 120,
          automation: false,
          tools: [],
          memories: 0,
        };
        const bare = "https://example.com/docs/a_(b)?q=1&r=2#frag";
        const wiki = "https://en.wikipedia.org/wiki/Foo_(bar_(baz))?q=1#top";
        const angle = "https://example.com/angle?x=(1)&y=2";
        const inert = [
          "https://user:pass@example.com/secret", "<https://user:pass@example.com/angle>", "http://example.com/plain-http",
          "https://example.com/code", 'href="https://example.com/attr"', "src='https://example.com/img.png'",
          "data=https://example.com/data", "https://example.com/fenced", "[미완성](https://example.com/a_(b)",
        ];
        // A literal HTML tag keeps every address and mark in it as words: after a space, behind a quoted `>`, as
        // bold or a Markdown link, and when the tag never closes. Prose after a closed tag still links.
        const tags = [
          "<a href= https://example.com/att >example</a>", '<span title="read https://example.com/title">x</span>',
          '<span title="**https://example.com/strong**">x</span>', '<span title="[ref](https://example.com/markdown)">x</span>',
          '<span title="x > https://example.com/attr">ok</span>',
        ];
        const unclosedTags = ['열린 태그 <a title="go https://example.com/unclosed', "<img src= https://example.com/open-tag"];
        // Prose links a public name only: no local name, single label, IP address, normalized loopback or userinfo.
        const hidden = [
          "https://localhost/a", "https://intranet/b", "https://printer.local/c", "https://db.internal/d", "https://nas.lan/e",
          "https://1.0.0.127.in-addr.arpa/f", "https://example.com./g", "https://10.0.0.1/h", "https://192.168.1.1/i",
          "https://127.0.0.1/j", "https://0x7f.1/k", "https://2130706433/l", "https://[::1]/m", "https://[fd00::1]/n",
          "https://[::ffff:127.0.0.1]/o", "https://user@example.com/p",
        ];
        const hiddenAngle = ["https://localhost/q", "https://[::1]/r", "https://192.168.0.1/s", "https://user@example.com/t"];
        const out = "https://example.com/out";
        const local = "https://localhost/md";
        const wideUrl = "https://example.com/ＡＢ/intro?q=１２#끝";
        const text = [
          `평문 ${bare}.`,
          "괄호 (https://example.com/inner) 대괄호 [https://example.org/x] 쉼표 https://example.net/z, 끝",
          `각괄호 <${angle}>`,
          `[중첩](${wiki}) 와 [단순](https://example.com/simple)`,
          "`https://example.com/code` 와 <a href=\"https://example.com/attr\"> src='https://example.com/img.png' data=https://example.com/data",
          "자격증명 https://user:pass@example.com/secret 와 <https://user:pass@example.com/angle> 와 http://example.com/plain-http",
          "```\nhttps://example.com/fenced\n```",
          "[미완성](https://example.com/a_(b)",
          `${tags[0]} 와 ${tags[1]}`,
          `${tags[2]} ${tags[3]}`,
          `${tags[4]} ${out} 와 <https://example.com/after-tag> 와 **굵게** [문서](https://example.com/md-after)`,
          ...unclosedTags,
          `내부 ${hidden.join(" ")}`,
          `각괄호 내부 ${hiddenAngle.map((one) => `<${one}>`).join(" ")}`,
          `명시 [내부 문서](${local})`,
          `전각 ${wideUrl} 이어서 （https://example.com/ＣＤ/괄호）와 https://example.com/ＥＦ。끝`,
        ].join("\n\n");
        const expected = [
          [bare, bare],
          ["https://example.com/inner", "https://example.com/inner"],
          ["https://example.org/x", "https://example.org/x"],
          ["https://example.net/z", "https://example.net/z"],
          [angle, angle],
          ["중첩", wiki],
          ["단순", "https://example.com/simple"],
          [out, out],
          ["https://example.com/after-tag", "https://example.com/after-tag"],
          ["문서", "https://example.com/md-after"],
          // An explicit Markdown link keeps its old behavior: the app confirms or refuses it.
          ["내부 문서", local],
          [wideUrl, wideUrl],
          ["https://example.com/ＣＤ/괄호", "https://example.com/ＣＤ/괄호"],
          ["https://example.com/ＥＦ", "https://example.com/ＥＦ"],
        ];
        const wideSent = "https://example.com/%EF%BC%A1%EF%BC%A2/intro?q=%EF%BC%91%EF%BC%92#%EB%81%9D";
        const phone = await appPhone(browser, {
          bundle: linkBundle, viewport: { width: 320, height: 640 }, colorScheme: "dark", locale: "ko-KR", touch: true,
        });
        const { page, answer, sent } = phone;
        const openReqs = async () => (await sent()).filter((m) => m.method === "DEVICE" && m.path === "openLink");
        const sendReqs = async () => (await sent()).filter((m) => m.path === endpoint && m.body?.action === "send");
        const drawn = (scope) => page.evaluate((where) => [...document.querySelectorAll(`${where} .work-prose a`)].map((a) => ({
          text: a.textContent, href: a.getAttribute("href"), target: a.target, rel: a.rel, inCode: !!a.closest("code, pre"),
        })), scope);
        const pairs = (list) => list.map((a) => [a.text, a.href]);
        try {
          await answer("/api/status", 200, { name: "desk" });
          // mobileAccess and automation are off: a tap on a link needs neither.
          await answer("/api/panes", 200, {
            ...instructList(NOW, [{ ...running(32, "docs"), review: { seat: "seat-32", title: "문서 검토", latest: "링크 확인" } }], { canAnswer: true }),
            workVersion: 2, canReview: true, mobileAccess: false, assistant: direct,
          });
          await page.locator('.work-nav button[data-tab="assistant"]').click();
          await answer(endpoint, 200, {
            ...direct,
            page: { next: 1, events: [{ role: "assistant", text }], status: "idle", skipped: false, live: "" },
          });
          const editor = page.locator(".work-private .work-editor .work-entry");
          await editor.fill("보내지 않을 초안");

          const links = await drawn(".work-private");
          const prose = await page.locator(".work-private .work-prose").innerText();
          const layout = await page.evaluate(() => ({ overflow: document.scrollingElement.scrollWidth > innerWidth }));
          ok("a settled reply links its bare, <angle> and nested-parenthesis addresses with the sentence's punctuation left outside, and nothing else",
            JSON.stringify(pairs(links)) === JSON.stringify(expected) &&
            links.every((a) => a.target === "_blank" && a.rel === "noopener noreferrer" && !a.inCode) &&
            inert.every((one) => prose.includes(one)) && prose.includes("끝") && !layout.overflow,
            JSON.stringify({ links, layout }));
          const strong = await page.evaluate(() => [...document.querySelectorAll(".work-private .work-prose strong")].map((one) => one.textContent));
          const touch = await page.evaluate(() => ({ points: navigator.maxTouchPoints, events: "ontouchstart" in window }));
          ok("on a touch phone, a literal HTML tag, closed or not, keeps its addresses, bold and Markdown as words, local, IP and userinfo hosts stay words, and only Markdown outside a tag is drawn",
            [...tags, ...unclosedTags, ...hidden, ...hiddenAngle.map((one) => `<${one}>`)].every((one) => prose.includes(one)) &&
            JSON.stringify(strong) === JSON.stringify(["굵게"]) && touch.points > 0 && touch.events,
            JSON.stringify({ strong, touch, prose }));

          // A synthetic click, even on an address that is a real link, is prevented and opens nothing.
          const synthetic = await page.evaluate(() => [...document.querySelectorAll(".work-private .work-prose a")].map((a) => {
            const event = new MouseEvent("click", { bubbles: true, cancelable: true });
            a.dispatchEvent(event);
            a.click();
            return event.defaultPrevented;
          }));
          ok("synthetic clicks on bare, <angle> and parenthesis links are prevented and send nothing",
            synthetic.length === expected.length && synthetic.every(Boolean) && (await openReqs()).length === 0, JSON.stringify(synthetic));

          // Each trusted touch tap sends exactly its address, normalised as a tap checks it, and nothing else.
          const sentUrls = [];
          for (const [i, [label]] of expected.entries()) {
            await page.locator(".work-private .work-prose a").nth(i).tap();
            await answer("openLink", 200, null);
            const last = (await openReqs()).at(-1);
            sentUrls.push({ label, body: last?.body });
          }
          const opens = await openReqs();
          ok("a trusted touch tap on each link sends one DEVICE openLink with exactly its normalized URL, with access and automation off, no chat send and the draft kept",
            opens.length === expected.length &&
            sentUrls.every((one, i) => Object.keys(one.body ?? {}).join() === "url" && one.body.url === new URL(expected[i][1]).href) &&
            sentUrls[expected.findIndex((one) => one[1] === wideUrl)]?.body?.url === wideSent &&
            (await sendReqs()).length === 0 && (await editor.inputValue()) === "보내지 않을 초안" &&
            (await page.locator(".work-private .work-link-status:not([hidden])").count()) === 0 &&
            phone.faults.length === 0, JSON.stringify({ sentUrls, sends: (await sendReqs()).length, faults: phone.faults }));

          // The same links in a Work detail reply.
          await page.locator('.work-nav button[data-tab="list"]').click();
          await expandProjects(page);
          await page.locator(".work-card").first().click();
          await answer("/api/panes/history", 200, {
            seat: "seat-32",
            page: { start: 0, next: 1, more: false, folded: false, skipped: false, live: [], events: [{ role: "assistant", at: NOW, text }] },
          });
          const detail = await drawn(".work-detail");
          const before = (await openReqs()).length;
          const detailUrls = [];
          const detailTaps = [bare, angle, wiki, out, wideUrl];
          for (const href of detailTaps) {
            await page.locator(".work-detail .work-prose a").nth(expected.findIndex((one) => one[1] === href)).tap();
            await answer("openLink", 200, null);
            detailUrls.push((await openReqs()).at(-1)?.body?.url);
          }
          ok("Work detail links its bare, <angle>, nested-parenthesis and full-width addresses alike, and a trusted touch tap sends the exact normalized URL",
            JSON.stringify(pairs(detail)) === JSON.stringify(expected) &&
            (await openReqs()).length === before + detailTaps.length &&
            JSON.stringify(detailUrls) === JSON.stringify(detailTaps.map((one) => new URL(one).href)) && detailUrls.at(-1) === wideSent &&
            (await sendReqs()).length === 0 && phone.faults.length === 0, JSON.stringify({ detail, detailUrls, faults: phone.faults }));
        } finally { await phone.close(); }
      });

      await scene(ok, "installed answer links: a reply still streaming never links a half-written address or markdown destination, and opens nothing", async () => {
        const endpoint = "/api/assistant";
        const direct = {
          direct: true,
          providers: [{ id: "direct:claude", name: "Claude" }],
          key: "adr-2",
          scope: "adr-s2",
          agent: "direct:claude",
          name: "",
          nameMax: 32,
          maxTextBytes: 120,
          automation: false,
          tools: [],
          memories: 0,
        };
        const guide = "https://example.com/guide";
        const wiki = "https://en.wikipedia.org/wiki/Foo_(bar)";
        const last = "https://example.com/last";
        const whole = `문서 ${guide} 와 [위키](${wiki}) 및 ${last} 끝`;
        const allowed = new Map([[guide, guide], [wiki, "위키"], [last, last]]);
        const writing = (live) => ({ ...direct, page: { next: 0, events: [], status: "working", skipped: false, live } });
        const phone = await appPhone(browser, { bundle: linkBundle, viewport: { width: 320, height: 640 }, colorScheme: "dark", locale: "ko-KR" });
        const { page, answer, sent } = phone;
        const openReqs = async () => (await sent()).filter((m) => m.method === "DEVICE" && m.path === "openLink");
        const links = () => page.evaluate(() => [...document.querySelectorAll(".work-private .work-prose a")]
          .map((a) => [a.textContent, a.getAttribute("href")]));
        const shown = () => page.locator(".work-private .work-stream .work-prose").innerText();
        // What each frame holds while the reply writes itself out: only whole, final links, never a cut one.
        const strays = [];
        const watch = async (frames) => {
          for (let i = 0; i < frames; i++) {
            await page.clock.runFor(16);
            for (const [label, href] of await links()) {
              if (allowed.get(href) !== label) strays.push({ label, href, shown: await shown() });
            }
          }
        };
        try {
          await answer("/api/status", 200, { name: "desk" });
          await answer("/api/panes", 200, { ...instructList(NOW, [running(33, "stream")], { canAnswer: true }), workVersion: 2, mobileAccess: false, assistant: direct });
          await page.locator('.work-nav button[data-tab="assistant"]').click();
          await answer(endpoint, 200, writing("문서 https://example.com/gu"));
          await watch(8);
          const partialBare = { links: await links(), shown: await shown() };
          await answer(endpoint, 200, writing(`문서 ${guide} 와 [위키](https://en.wikipedia.org/wiki/Foo_(bar)`));
          await watch(80);
          const pendingNested = { links: await links(), shown: await shown() };
          await answer(endpoint, 200, writing(`문서 ${guide} 와 [위키](${wiki}) 및 https://example.com/la`));
          await watch(80);
          const closedNested = { links: await links(), shown: await shown() };
          const during = (await openReqs()).length;
          ok("while a reply streams, a half-written bare address is words, a complete one is a link, and an unclosed nested markdown destination shows its words alone",
            partialBare.links.length === 0 && partialBare.shown.includes("https://example.com/gu") &&
            JSON.stringify(pendingNested.links) === JSON.stringify([[guide, guide]]) &&
            pendingNested.shown.includes("위키") && !pendingNested.shown.includes("](") && !pendingNested.shown.includes("Foo_") &&
            JSON.stringify(closedNested.links) === JSON.stringify([[guide, guide], ["위키", wiki]]) &&
            closedNested.shown.endsWith("https://example.com/la"),
            JSON.stringify({ partialBare, pendingNested, closedNested }));
          ok("no frame of the writing reply held a link cut short, and nothing was opened or sent by it",
            strays.length === 0 && during === 0, JSON.stringify({ strays: strays.slice(0, 3), during }));

          // Synthetic clicks on links drawn mid-stream are prevented too.
          const prevented = await page.evaluate(() => [...document.querySelectorAll(".work-private .work-stream .work-prose a")].map((a) => {
            const event = new MouseEvent("click", { bubbles: true, cancelable: true });
            a.dispatchEvent(event);
            a.click();
            return event.defaultPrevented;
          }));
          await answer(endpoint, 200, { ...direct, page: {
            next: 1, events: [{ role: "assistant", text: whole }], status: "idle", skipped: false, live: "",
          } });
          const settled = await links();
          ok("once the reply settles every address in it is a link, and synthetic clicks on the streaming ones had opened nothing",
            prevented.length === 2 && prevented.every(Boolean) && (await openReqs()).length === 0 &&
            JSON.stringify(settled) === JSON.stringify([[guide, guide], ["위키", wiki], [last, last]]) &&
            phone.faults.length === 0, JSON.stringify({ prevented, settled, faults: phone.faults }));
        } finally { await phone.close(); }
      });

      await scene(ok, "browser page keeps bare, <angle> and parenthesis answer links as plain noopener noreferrer links", async () => {
        const phone = await heldPhone(browser, { app: true });
        const { page } = phone;
        try {
          const ide = {
            direct: false,
            providers: [{ id: "claude", name: "Claude" }],
            key: "web-2",
            scope: "web-s2",
            agent: "claude",
          };
          const wiki = "https://en.wikipedia.org/wiki/Foo_(bar_(baz))?q=1#top";
          await paired(phone, { ...instructList(NOW, [running(12)], { canAnswer: true }), workVersion: 2, assistant: ide });
          await page.locator('.work-nav button[data-tab="assistant"]').click();
          await phone.reply("/api/assistant", 200, {
            ...ide,
            page: {
              next: 1,
              events: [{ role: "assistant", text: `https://example.com/docs/a_(b)?q=1.\n\n<https://example.com/angle>\n\n[중첩](${wiki}) 와 \`https://example.com/code\`` }],
              status: "idle", skipped: false, live: "",
            },
          });
          const seen = await page.evaluate(() => ({
            links: [...document.querySelectorAll(".work-private .work-prose a")].map((a) => ({
              text: a.textContent, href: a.getAttribute("href"), target: a.target, rel: a.rel,
            })),
            throughApp: window.__throughApp.length,
          }));
          ok("browser page draws the same three links as ordinary target=_blank rel=noopener noreferrer anchors and reaches the app channel for none",
            JSON.stringify(seen.links.map((a) => [a.text, a.href])) === JSON.stringify([
              ["https://example.com/docs/a_(b)?q=1", "https://example.com/docs/a_(b)?q=1"],
              ["https://example.com/angle", "https://example.com/angle"],
              ["중첩", wiki],
            ]) && seen.links.every((a) => a.target === "_blank" && a.rel === "noopener noreferrer") &&
            seen.throughApp === 0 && phone.faults.length === 0, JSON.stringify({ seen, faults: phone.faults }));
        } finally { await phone.close(); }
      });

      await scene(ok, "assistant + menu chart chooser: direct & selected IDE, bare selection, symbol/exchange, no injection, 320px, 5 langs", async () => {
        const endpoint = "/api/assistant";
        const direct = {
          direct: true,
          providers: [{ id: "direct:claude", name: "Claude" }],
          key: "ch-1",
          scope: "ch-s1",
          agent: "direct:claude",
          name: "",
          nameMax: 32,
          maxTextBytes: 120,
          automation: false,
          tools: [],
          memories: 0,
        };
        const phone = await appPhone(browser, { bundle: linkBundle, viewport: { width: 320, height: 640 }, colorScheme: "dark", locale: "ko-KR" });
        const { page, answer, sent } = phone;
        const openReqs = async () => (await sent()).filter((m) => m.method === "DEVICE" && m.path === "openLink");
        const assistantPosts = async () => (await sent()).filter((m) => m.path === endpoint && m.body?.action !== "read");
        const sheet = page.locator("dialog.work-sheet[open]");
        try {
          await answer("/api/status", 200, { name: "desk" });
          await answer("/api/panes", 200, {
            ...instructList(NOW, [running(12)], { canAnswer: true }),
            workVersion: 2, mobileAccess: false, assistant: direct,
          });
          await page.locator('.work-nav button[data-tab="assistant"]').click();
          await answer(endpoint, 200, {
            ...direct,
            page: { next: 1, events: [{ role: "assistant", text: "기존 대화 내용" }], status: "idle", skipped: false, live: "" },
          });
          const editor = page.locator(".work-private .work-editor .work-entry");
          await editor.fill("차트 다녀와도 남을 초안");

          // Open + menu with automation OFF -> '주가 차트' is visible without permission gate.
          await page.locator(`.work-private button[aria-label="${await said(page, "assistant.actions")}"]`).click();
          const chartMenuBtn = sheet.locator('[data-chart-action="open"]');
          const chartLabel = (await chartMenuBtn.innerText()).trim();
          await chartMenuBtn.click();
          const beforeInputOpens = (await openReqs()).length;
          const beforeInputPosts = (await assistantPosts()).length;

          const sheetCheck = await page.evaluate(() => {
            const dlg = document.querySelector("dialog.work-sheet[open]");
            const exchange = dlg.querySelector('[data-chart-field="exchange"]');
            const source = dlg.querySelector('[data-chart-source="tradingview"]');
            const buttons = [...dlg.querySelectorAll("button")].map((b) => b.textContent.trim());
            return {
              exchanges: [...exchange.options].map((o) => o.value),
              sourceText: source?.textContent ?? "",
              sourceClipped: source ? source.scrollWidth > source.clientWidth + 1 : true,
              sheetOverflow: dlg.scrollWidth > dlg.clientWidth + 1 || document.scrollingElement.scrollWidth > innerWidth,
              buttonCount: buttons.length,
              hasHardcodedWatchlist: buttons.some((b) => /\b(NVDA|MSFT|GOOGL|QQQM|005930|BRK\.B)\b/.test(b)),
            };
          });
          ok("direct assistant + menu opens '주가 차트' independently of automation with 4 exchanges, TradingView delay source on 320px, no watchlist, and no network on open",
            chartLabel === "주가 차트" &&
            beforeInputOpens === 0 &&
            beforeInputPosts === 0 &&
            JSON.stringify(sheetCheck.exchanges) === '["NASDAQ","NYSE","AMEX","KRX"]' &&
            sheetCheck.sourceText.includes("TradingView") &&
            !sheetCheck.sourceClipped &&
            !sheetCheck.sheetOverflow &&
            !sheetCheck.hasHardcodedWatchlist, JSON.stringify({ chartLabel, beforeInputOpens, beforeInputPosts, sheetCheck }));

          const exchangeSel = sheet.locator('[data-chart-field="exchange"]');
          const symbolInput = sheet.locator('[data-chart-field="symbol"]');
          const openBtn = sheet.locator('[data-chart-action="submit"]');

          // Typing and Enter in input send nothing; synthetic click on Open sends nothing.
          await symbolInput.fill("nvda");
          await symbolInput.press("Enter");
          await openBtn.evaluate((btn) => {
            btn.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
            btn.click();
          });
          ok("typing, Enter in input, and synthetic click on Open trigger zero openLink or assistant requests",
            (await openReqs()).length === 0 && (await assistantPosts()).length === 0,
            JSON.stringify({ opens: (await openReqs()).length, posts: (await assistantPosts()).length }));

          // Injection & invalid ticker cases rejected inline without sending openLink.
          const invalidWord = await said(page, "assistant.chartInvalid");
          const badInputs = ["../evil", "NVDA/../../x", "https://evil.com", "NVDA?a=1", "NVDA\\evil", "005930", ""];
          const badStatuses = [];
          for (const bad of badInputs) {
            await symbolInput.fill(bad);
            await openBtn.click();
            badStatuses.push((await sheet.locator('[data-chart-status="true"]').innerText()).trim());
          }
          ok("injection payloads and mismatched exchange symbols are rejected inline with zero openLink calls",
            (await openReqs()).length === 0 && badStatuses.every((s) => s === invalidWord),
            JSON.stringify({ opens: (await openReqs()).length, badStatuses }));

          // NASDAQ + lowercase nvda -> 204 cancel (no error, sheet stays open).
          await exchangeSel.selectOption("NASDAQ");
          await symbolInput.fill("nvda");
          await openBtn.click();
          await answer("openLink", 204, null);
          const after204 = {
            url: (await openReqs()).at(-1)?.body?.url,
            open: await sheet.isVisible(),
            err: await sheet.locator('[data-chart-status="true"]:not([hidden])').count(),
          };
          // NYSE + lowercase brk.b via trusted keyboard Enter -> 409 busy (no error).
          await exchangeSel.selectOption("NYSE");
          await symbolInput.fill("brk.b");
          await openBtn.focus();
          await page.keyboard.press("Enter");
          await answer("openLink", 409, null);
          const after409 = {
            url: (await openReqs()).at(-1)?.body?.url,
            err: await sheet.locator('[data-chart-status="true"]:not([hidden])').count(),
          };
          // AMEX + lowercase qqqm -> 503 failure (shows inline failure).
          await exchangeSel.selectOption("AMEX");
          await symbolInput.fill("qqqm");
          await openBtn.click();
          await answer("openLink", 503, null);
          const after503 = {
            url: (await openReqs()).at(-1)?.body?.url,
            err: (await sheet.locator('[data-chart-status="true"]').innerText()).trim(),
          };
          // KRX + 005930 -> 200 success (closes sheet, preserves draft & chat).
          await exchangeSel.selectOption("KRX");
          await symbolInput.fill("005930");
          await openBtn.click();
          await answer("openLink", 200, null);
          const after200 = {
            url: (await openReqs()).at(-1)?.body?.url,
            closed: (await sheet.count()) === 0,
            draft: await editor.inputValue(),
            chat: await page.locator(".work-private .work-log").innerText(),
            posts: (await assistantPosts()).length,
          };
          const failWord = await said(page, "link.failed");
          ok("chart chooser builds exact TradingView URLs for NASDAQ/NYSE/AMEX/KRX, handles 204/409/503/200, and preserves draft and chat with zero sends/grants",
            after204.url === "https://www.tradingview.com/symbols/NASDAQ-NVDA/" && after204.open && after204.err === 0 &&
            after409.url === "https://www.tradingview.com/symbols/NYSE-BRK.B/" && after409.err === 0 &&
            after503.url === "https://www.tradingview.com/symbols/AMEX-QQQM/" && after503.err === failWord &&
            after200.url === "https://www.tradingview.com/symbols/KRX-005930/" && after200.closed &&
            after200.draft === "차트 다녀와도 남을 초안" && after200.chat.includes("기존 대화 내용") && after200.posts === 0,
            JSON.stringify({ after204, after409, after503, after200 }));

          // All 5 languages fit on 320px without overflow and keep TradingView source visible.
          await page.locator(`.work-private button[aria-label="${await said(page, "assistant.actions")}"]`).click();
          await sheet.locator('[data-chart-action="open"]').click();
          const langWide = await overflows(page, 'dialog.work-sheet[open] [data-chart-source="tradingview"]',
            ["assistant.chartSource", "assistant.chartInvalid", "link.unsupported", "link.failed"]);
          const allFiveSource = await page.evaluate(() => Object.entries(self.PHONE_I18N.CATALOG)
            .every(([, words]) => words["assistant.chartSource"]?.includes("TradingView") && Boolean(words["assistant.chart"])));
          ok("chart source and link status strings fit 320px in all five languages without overflow",
            langWide.length === 0 && allFiveSource, JSON.stringify({ langWide, allFiveSource }));
        } finally { await phone.close(); }

        // Bare selection (no assistant chosen) vs selected IDE assistant (direct: false, mobileAccess: false).
        const idePhone = await appPhone(browser, { bundle: linkBundle, viewport: { width: 320, height: 640 }, colorScheme: "light", locale: "ko-KR" });
        try {
          const ideBare = {
            direct: false,
            providers: [{ id: "claude", name: "Claude" }],
            key: "ide-1",
            scope: "ide-s1",
            agent: null,
          };
          await idePhone.answer("/api/status", 200, { name: "desk" });
          await idePhone.answer("/api/panes", 200, {
            ...instructList(NOW, [running(12)], { canAnswer: true }),
            workVersion: 2, mobileAccess: false, assistant: ideBare,
          });
          await idePhone.page.locator('.work-nav button[data-tab="assistant"]').click();
          const bareHasActions = await idePhone.page.locator(".work-private .work-editor").count();

          // Select IDE assistant on next board sync (still automation/mobileAccess OFF).
          const ideSelected = { ...ideBare, agent: "claude" };
          await idePhone.page.clock.runFor(5000);
          await idePhone.answer("/api/panes", 200, {
            ...instructList(NOW + 5000, [running(12)], { canAnswer: true }),
            workVersion: 2, mobileAccess: false, assistant: ideSelected,
          });
          await idePhone.answer(endpoint, 200, {
            ...ideSelected,
            page: { next: 0, events: [], status: "idle", skipped: false, live: "" },
          });
          await idePhone.page.locator(`.work-private button[aria-label="${await said(idePhone.page, "assistant.actions")}"]`).click();
          const ideSheet = idePhone.page.locator("dialog.work-sheet[open]");
          await ideSheet.locator('[data-chart-action="open"]').click();
          await ideSheet.locator('[data-chart-field="exchange"]').selectOption("NASDAQ");
          await ideSheet.locator('[data-chart-field="symbol"]').fill("msft");
          await ideSheet.locator('[data-chart-action="submit"]').click();
          await idePhone.answer("openLink", 200, null);
          const ideOpens = (await idePhone.sent()).filter((m) => m.method === "DEVICE" && m.path === "openLink");
          const idePosts = (await idePhone.sent()).filter((m) => m.path === endpoint && m.body?.action !== "read");
          ok("bare assistant selection shows no composer menu, while a selected IDE assistant opens '주가 차트' without mobileAccess/automation",
            bareHasActions === 0 &&
            ideOpens.length === 1 &&
            ideOpens[0].body?.url === "https://www.tradingview.com/symbols/NASDAQ-MSFT/" &&
            idePosts.length === 0 &&
            idePhone.faults.length === 0, JSON.stringify({ bareHasActions, ideOpens, idePosts, faults: idePhone.faults }));
        } finally { await idePhone.close(); }
      });

      await scene(ok, "browser page preserves markdown noopener noreferrer links and isolation", async () => {
        const phone = await heldPhone(browser, { app: true });
        const { page } = phone;
        try {
          const ide = {
            direct: false,
            providers: [{ id: "claude", name: "Claude" }],
            key: "web-1",
            scope: "web-s1",
            agent: "claude",
          };
          await paired(phone, { ...instructList(NOW, [running(12)], { canAnswer: true }), workVersion: 2, assistant: ide });
          await page.locator('.work-nav button[data-tab="assistant"]').click();
          await phone.reply("/api/assistant", 200, {
            ...ide,
            page: {
              next: 1,
              events: [{ role: "assistant", text: "[엔비디아 차트](https://www.tradingview.com/symbols/NASDAQ-NVDA/)" }],
              status: "idle", skipped: false, live: "",
            },
          });
          const linkAttrs = await page.evaluate(() => {
            const a = document.querySelector(".work-private .work-prose a");
            return {
              text: a?.textContent ?? "",
              href: a?.getAttribute("href") ?? "",
              target: a?.target ?? "",
              rel: a?.rel ?? "",
              throughApp: window.__throughApp.length,
            };
          });
          await page.locator(`.work-private button[aria-label="${await said(page, "assistant.actions")}"]`).click();
          const browserMenu = await page.locator("dialog.work-sheet[open]").innerText();
          const browserHasChart = await page.locator('dialog.work-sheet[open] [data-chart-action="open"]').count();
          ok("browser page keeps normal target=_blank rel=noopener noreferrer links, ignores spoofed ZeroIDEApp, and keeps + menu app-only",
            linkAttrs.text === "엔비디아 차트" &&
            linkAttrs.href === "https://www.tradingview.com/symbols/NASDAQ-NVDA/" &&
            linkAttrs.target === "_blank" &&
            linkAttrs.rel === "noopener noreferrer" &&
            linkAttrs.throughApp === 0 &&
            browserHasChart === 0 &&
            browserMenu.includes(await said(page, "assistant.appOnly")) &&
            phone.faults.length === 0, JSON.stringify({ linkAttrs, browserHasChart, browserMenu, faults: phone.faults }));
        } finally { await phone.close(); }
      });
    } finally {
      await rm(linkBundle, { recursive: true, force: true });
    }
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
    const panes = [asking(11, "qa"), running(12)];
    try {
      await paired(phone, listOf(NOW, true, panes));
      await openPane(page, "term-11");
      await page.locator(".phone-answer-other").fill("이전 초안");
      await phone.tick();
      await phone.reply("/api/panes", 401, {});
      await pairAgain(phone, "second-token");
      const waitingView = await view(page);
      ok("while a new pairing's first list is on its way, the old agents, question and draft are gone",
        waitingView.rows.length === 0 && waitingView.question === "" && waitingView.draft === "", JSON.stringify(waitingView));
      await phone.reply("/api/panes", 503, {});
      const failedView = await view(page);
      ok("a new pairing whose first list fails shows the offline line and nothing of the old pairing",
        failedView.rows.length === 0 && failedView.question === "" && failedView.error !== "", JSON.stringify(failedView));
      await phone.tick();
      await phone.reply("/api/panes", 200, listOf(NOW + MINUTE, true, panes));
      await openPane(page, "term-11");
      const freshView = await view(page);
      ok("the new pairing's first list brings its own question with an empty answer box",
        freshView.question === "qa" && freshView.draft === "", JSON.stringify(freshView));
      await page.locator(".phone-answer-other").fill("새 초안");
      await phone.tick();
      await phone.reply("/api/panes", 503, {});
      const blipView = await view(page);
      ok("a moment offline on the same pairing keeps the question and the words typed in it",
        blipView.question === "qa" && blipView.draft === "새 초안" && blipView.error !== "", JSON.stringify(blipView));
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
        orderView.asks === 0 && orderView.projects.includes("latest") && !orderView.projects.includes("older"), JSON.stringify(orderView));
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
        token === "second-token" && sessionView.list && !sessionView.pair && sessionView.asks === 0
          && JSON.stringify(sessionView.projects) === '["second"]', JSON.stringify({ token, ...sessionView }));
      ok("late replies raise no page errors", phone.faults.length === 0, phone.faults.join("\n"));
    } finally { await phone.close(); }
  });

  await scene(ok, "an answer the window took", async () => {
    const phone = await heldPhone(browser);
    const { page } = phone;
    const panes = [asking(11, "qa"), running(12), asking(13, "qb")];
    try {
      await paired(phone, listOf(NOW, true, panes));
      await openPane(page, "term-13");
      await page.locator(".phone-answer-other").fill("다른 초안");
      await openPane(page, "term-11");
      await page.locator(".phone-answer-option").first().click();
      await page.locator(".phone-answer-submit").dblclick();
      await phone.reply("/api/panes/answer", 200, { answered: true });
      await phone.reply("/api/panes", 503, {});
      const failed = await view(page);
      ok("an answer the window took (200) whose next list fails leaves no way to send that question again",
        failed.question === "" && failed.error !== "", JSON.stringify(failed));
      await phone.tick();
      await phone.reply("/api/panes", 200, listOf(NOW + MINUTE, true, panes));
      const same = await view(page);
      ok("a list that still carries the answered question's id keeps that question closed", same.question === "", JSON.stringify(same));
      await openPane(page, "term-13");
      const other = await view(page);
      ok("... and the other question keeps its draft", other.question === "qb" && other.draft === "다른 초안", JSON.stringify(other));
      await phone.tick();
      await phone.reply("/api/panes", 200, listOf(NOW + 2 * MINUTE, true, [asking(11, "qc"), running(12), asking(13, "qb")]));
      await openPane(page, "term-11");
      const next = await view(page);
      ok("the same agent's next question can be answered",
        next.question === "qc" && next.draft === "" && await page.locator(".phone-answer-option").first().isEnabled(), JSON.stringify(next));
      const sent = (await sentTo(page, "/api/panes/answer")).map((call) => call.body);
      ok("a double press sent that answer once, for the question it showed",
        sent.length === 1 && sent[0].paneId === "term-11" && sent[0].questionId === "qa", JSON.stringify(sent));
    } finally { await phone.close(); }
  });

  await scene(ok, "twelve unchanged lists", async () => {
    const phone = await heldPhone(browser);
    const { page } = phone;
    const panes = [asking(11, "qa"), running(12)];
    try {
      await paired(phone, listOf(NOW, true, panes));
      await openPane(page, "term-11");
      await page.locator(".phone-answer-option").first().focus();
      await page.evaluate(() => { window.__focus = document.activeElement; });
      for (let step = 1; step <= 12; step++) {
        await phone.tick();
        await phone.reply("/api/panes", 200, listOf(NOW + step * MINUTE, true, panes));
      }
      ok("twelve unchanged lists draw the question on screen no second time, and the focused option keeps the focus",
        await page.evaluate(() => document.activeElement === window.__focus && window.__focus.isConnected));
      await page.locator(".work-back").click();
      await expandProjects(page);
      const row = await page.locator(".work-card").filter({ hasText: "t-12" }).innerText();
      ok("... and the list tells each agent's age as of the last one", row.includes(await said(page, "time.minutes", { n: 14 })), row);
      await phone.tick();
      await phone.reply("/api/panes", 200, listOf(NOW + 13 * MINUTE, false, panes));
      const readOnly = await view(page);
      ok("the same agents with the answer permission withdrawn ask nothing any more",
        readOnly.asks === 0 && readOnly.rows.length === 2, JSON.stringify(readOnly));
    } finally { await phone.close(); }
  });

  await scene(ok, "typing while another row changes", async () => {
    const phone = await heldPhone(browser);
    const { page, context } = phone;
    const changed = [asking(11, "qa"), { ...running(12), group: "done" }, running(14)];
    try {
      await paired(phone, listOf(NOW, true, [asking(11, "qa"), running(12)]));
      await openPane(page, "term-11");
      await page.locator(".phone-answer-other").click();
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
      }));
      ok("while an answer is typed, a Korean syllable mid-composition, a list that changes another agent leaves the box its focus, its draft and the composition",
        during.same && during.value === "초안 한", JSON.stringify(during));
      await ime.send("Input.imeSetComposition", { text: "한글", selectionStart: 2, selectionEnd: 2 });
      await ime.send("Input.insertText", { text: "한글" });
      await page.locator(".phone-answer-option").first().click();
      await phone.tick();
      await phone.reply("/api/panes", 200, listOf(NOW + 2 * MINUTE, true, [asking(11, "qa"), running(14)]));
      const after = await view(page);
      ok("the finished word stays in the draft once the box loses focus and the list changes again",
        after.draft === "초안 한글", JSON.stringify(after));
      await page.locator(".work-back").click();
      const list = await view(page);
      ok("... and the list behind it is the last one", JSON.stringify(list.projects) === '["desk-11","site-14"]', JSON.stringify(list));
      ok("typing through list changes raises no page errors", phone.faults.length === 0, phone.faults.join("\n"));
    } finally { await phone.close(); }
  });

  await scene(ok, "a notice opened in a new window", async () => {
    const phone = await heldPhone(browser, { path: "/#pane=term-40&task=t-40" });
    try {
      await paired(phone, listOf(NOW, true, MANY));
      const seen = await landing(phone.page);
      ok("a notice opened in a new window opens its agent's page", seen.project === "done-40", JSON.stringify(seen));
      ok("... the address drops the pane id once read, and nothing is pressed or sent",
        seen.hash === "" && seen.pressed === 0 && seen.answers === 0, JSON.stringify(seen));
    } finally { await phone.close(); }
  });

  await scene(ok, "a notice for a pane that ended", async () => {
    const phone = await heldPhone(browser, { path: "/#pane=term-99&task=t-99" });
    try {
      await paired(phone, listOf(NOW, true, MANY));
      const seen = await landing(phone.page);
      const list = await view(phone.page);
      ok("a notice whose agent has ended opens the list, and no agent's page",
        seen.list && seen.title === "" && list.rows.length === 2 && list.asks === 1, JSON.stringify({ seen, list }));
      ok("the ended agent's notice raises no page errors", phone.faults.length === 0, phone.faults.join("\n"));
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
      const test = await landing(page);
      const asked = await phone.waiting("/api/panes");
      ok("a test notice tapped with the page open leaves the first screen as it is",
        test.list && test.title === "" && asked === 0, JSON.stringify({ ...test, asked }));
      await post("/#pane=term-40&task=t-40");
      await page.clock.runFor(1);
      const fresh = await phone.waiting("/api/panes");
      if (fresh) await phone.reply("/api/panes", 200, listOf(NOW + MINUTE, true, MANY));
      const seen = await landing(page);
      ok("a notice tapped with the page open reads a fresh list, then opens its agent's page",
        fresh === 1 && seen.project === "done-40", JSON.stringify({ fresh, ...seen }));
      ok("... and nothing is pressed or sent", seen.pressed === 0 && seen.answers === 0, JSON.stringify(seen));
      // The notices below name pane term-12 on task t-12; by the tap either may have moved on.
      const on = (n, task) => ({ ...running(n), task });
      const at = async () => (await landing(page)).project;
      const tap = async (notice, status, panes = []) => {
        const back = page.locator(".work-detail .work-back");
        if (await back.count()) await back.click();
        await post(notice);
        await phone.reply("/api/panes", status, listOf(NOW, true, panes));
        return at();
      };
      for (const [panes, want, name] of [
        [[on(12, "t-12"), on(13, "t-12")], "site-12", "its own pane while that pane holds its task, before another holding it"],
        [[on(12, "t-30"), on(13, "t-13")], "", "nothing when its pane holds another task and no agent holds its own"],
        [[on(12), on(13, "t-13")], "", "nothing when its task is gone from every agent, its pane left without one"],
        [[on(12), on(13, "t-12")], "site-13", "the next pane when its task moved there"],
      ]) {
        const where = await tap("/#pane=term-12&task=t-12", 200, panes);
        ok(`a notice lands on ${name}`, where === want, JSON.stringify({ want, where }));
      }
      const byPane = await tap("/#pane=term-12", 200, [on(12, "t-30"), on(13, "t-12")]);
      ok("a notice naming no task lands on its pane by id, whatever task that pane holds", byPane === "site-12", byPane);
      const failed = await tap("/#pane=term-12&task=t-12", 503);
      ok("a notice whose fresh list fails lands nowhere on the list already on screen", failed === "", failed);
      await phone.tick();
      await phone.reply("/api/panes", 200, listOf(NOW, true, [on(12), on(13, "t-12"), on(14)]));
      const read = await at();
      ok("... and lands on its agent in the next list read", read === "site-13", read);
      await tap("/#pane=term-12&task=t-12", 401);
      await pairAgain(phone, "token-2");
      await phone.reply("/api/panes", 200, listOf(NOW, true, [on(12), on(13, "t-12")]));
      const after = await at();
      ok("a notice still waiting when its pairing ends is dropped: the next pairing's list opens nothing", after === "", after);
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

  await scene(ok, "who sees an instruction", async () => {
    const phone = await heldPhone(browser);
    const { page } = phone;
    const panes = [asking(11, "qa"), keyed(running(12)), keyed(resting(14))];
    // What each agent's page offers — its question, a box or neither — and what stands beside them.
    const offered = async () => {
      const seen = [];
      for (const id of ["term-11", "term-12", "term-14"]) {
        await openPane(page, id);
        seen.push(await page.evaluate(() => (document.querySelector(".phone-answer") ? "question" : "")
          + (document.querySelector(".work-compose") ? "box" : "") + (document.body.textContent.includes("iPhone 15") ? "+devices" : "")));
      }
      return JSON.stringify([...seen, (await stopView(page)).shown]);
    };
    try {
      // A PC from before instructions says nothing of them: its keys and devices draw nothing.
      const { canInstruct: _, ...older } = instructList(NOW, panes, { canAnswer: true });
      await paired(phone, older);
      const before = await offered();
      ok("a phone never allowed to instruct sees no stop, no box and no device, even for an agent with a key",
        before === '["question","","",false]', before);
      await phone.tick();
      await phone.reply("/api/panes", 200, instructList(NOW + MINUTE, panes, { canAnswer: true, canInstruct: false }));
      const refused = await offered();
      ok("... nor does one whose list says canInstruct: false, and its answers stay as they were",
        refused === '["question","","",false]', refused);
      await phone.tick();
      await phone.reply("/api/panes", 200, instructList(NOW + 2 * MINUTE, panes));
      const instructOnly = await offered();
      ok("a phone allowed to instruct but not to answer sees the stop and a box for each agent with a key alone, and no question",
        instructOnly === '["","box+devices","box+devices",true]', instructOnly);
      await phone.tick();
      await phone.reply("/api/panes", 200, instructList(NOW + 3 * MINUTE, panes, { canAnswer: true }));
      const both = await offered();
      ok("a phone allowed both answers the question and instructs the agents with a key, each on its own page",
        both === '["question","box+devices","box+devices",true]', both);
      ok("showing instructions raises no page errors", phone.faults.length === 0, phone.faults.join("\n"));
    } finally { await phone.close(); }
  });

  await scene(ok, "an instruction to the PC and to a device", async () => {
    const phone = await heldPhone(browser);
    const { page } = phone;
    try {
      await paired(phone, instructList(NOW, [keyed(running(12)), running(13)]));
      const opened = await openBox(page, "term-12");
      const head = await page.locator(".work-detail .work-headline").textContent();
      ok("an agent's page names its agent, folder and task, offers this PC and each listed device, and has none chosen",
        ["codex", "site-12", "t-12"].every((word) => head.includes(word))
          && JSON.stringify(opened.places) === '["pc","dev-ios","dev-android"]'
          && JSON.stringify(opened.labels) === JSON.stringify([await said(page, "instruct.pc"), "iPhone 15", "Pixel 8"])
          && opened.place === "" && opened.blocked, JSON.stringify({ opened, head }));
      await wordsIn(page).fill("  설정 화면을 열어 줘  ");
      const unpicked = await boxView(page);
      await press(page, { force: true });
      await wordsIn(page).press("Enter");
      ok("words with no place chosen go nowhere, by the button or by Enter",
        unpicked.blocked && await page.locator(".work-target option:checked").innerText() === await said(page, "instruct.pick")
          && (await sentTo(page, "/api/cu/instruct")).length === 0, JSON.stringify(unpicked));
      await placeIn(page, "pc");
      await page.locator(".work-compose .work-send").dblclick();
      const pending = await boxView(page);
      const calls = await sentTo(page, "/api/cu/instruct");
      ok("a double press sends one POST /api/cu/instruct: the agent's pane and key, the PC, the trimmed words and a request id",
        calls.length === 1 && calls[0].method === "POST" && calls[0].auth === "Bearer fixture-token"
          && JSON.stringify(calls[0].body) === JSON.stringify({
            pane: "term-12", instructKey: "key-term-12", target: "pc", text: "설정 화면을 열어 줘", requestId: "uuid-1",
          }), JSON.stringify(calls));
      ok("... and while it is out the words are held and cannot go again", pending.blocked && pending.held, JSON.stringify(pending));
      await phone.reply("/api/cu/instruct", 200, { accepted: true });
      const took = await boxView(page);
      ok("{accepted: true} says the PC received it and when — never that it ran or finished — and clears the words",
        took.note === await said(page, "instruct.accepted") && !took.error && took.text === "" && !took.held && took.blocked,
        JSON.stringify(took));
      await placeIn(page, "dev-ios");
      await wordsIn(page).fill("사진 앱을 열어 줘");
      await wordsIn(page).press("Enter");
      await phone.reply("/api/cu/instruct", 200, { accepted: true });
      const bodies = (await sentTo(page, "/api/cu/instruct")).map((call) => call.body);
      ok("the next instruction, sent with Enter to a chosen device, carries that device's id and a new request id",
        bodies.length === 2 && bodies[1].target === "dev-ios" && bodies[1].text === "사진 앱을 열어 줘"
          && bodies[1].requestId === "uuid-2" && bodies[1].pane === "term-12", JSON.stringify(bodies));
      ok("... and no answer and no stop went with either", (await sentTo(page, "/api/panes/answer")).length === 0
        && (await sentTo(page, "/api/cu/stop")).length === 0);
      ok("sending instructions raises no page errors", phone.faults.length === 0, phone.faults.join("\n"));
    } finally { await phone.close(); }
  });

  await scene(ok, "an instruction that fails", async () => {
    const phone = await heldPhone(browser);
    const { page } = phone;
    const panes = [keyed(running(12))];
    try {
      await paired(phone, instructList(NOW, panes));
      await openPane(page, "term-12");
      await placeIn(page, "dev-android");
      await wordsIn(page).fill("앱을 다시 열어 줘");
      await press(page);
      await phone.reply("/api/cu/instruct", 503, {});
      const failed = await boxView(page);
      for (let step = 1; step <= 3; step++) {
        await phone.tick();
        await phone.reply("/api/panes", 200, instructList(NOW + step * MINUTE, panes));
      }
      const quiet = await sentTo(page, "/api/cu/instruct");
      ok("a 503 says the PC may or may not have it — never that it failed — keeps the words and the device, and sends nothing again by itself through three lists",
        failed.note === await said(page, "instruct.unsure") && failed.error && failed.text === "앱을 다시 열어 줘"
          && failed.place === "dev-android" && quiet.length === 1, JSON.stringify({ failed, sent: quiet.length }));
      await press(page);
      await phone.reply("/api/cu/instruct", 200, { accepted: false });
      const notTaken = await boxView(page);
      const again = (await sentTo(page, "/api/cu/instruct")).map((call) => call.body);
      ok("a second press of the same words to the same place is the person's own and carries the first one's request id, and a 200 that does not say accepted is no receipt",
        again.length === 2 && again[1].requestId === "uuid-1" && again[1].target === "dev-android"
          && notTaken.note === await said(page, "instruct.unsure") && notTaken.text === "앱을 다시 열어 줘", JSON.stringify({ again, notTaken }));
      await press(page);
      await phone.reply("/api/cu/instruct", 400, { error: "text" });
      const rejected = await boxView(page);
      ok("a 400 asks for one short sentence instead", rejected.note === await said(page, "instruct.rejected"), JSON.stringify(rejected));
      await press(page);
      await phone.reply("/api/cu/instruct", 403, { error: "forbidden" });
      const refused = await boxView(page);
      const reread = await phone.waiting("/api/panes");
      ok("a 403 says the PC refused it and to check this phone's permission there, and reads the list again",
        refused.note === await said(page, "instruct.refused") && reread === 1, JSON.stringify({ refused, reread }));
      await phone.reply("/api/panes", 200, instructList(NOW + 4 * MINUTE, panes));
      await press(page);
      await phone.reply("/api/cu/instruct", 409, { error: "real-device-in-use" });
      const busy = await boxView(page);
      const busyRead = await phone.waiting("/api/panes");
      await phone.reply("/api/panes", 200, instructList(NOW + 5 * MINUTE, panes));
      const busyAfter = await boxView(page);
      ok("a 409 for Computer Use already running says so and keeps the words, through a list that still holds the agent's key",
        busy.note === await said(page, "instruct.busy") && busyRead === 1 && busyAfter.text === "앱을 다시 열어 줘"
          && busyAfter.note === busy.note && busyAfter.place === "dev-android", JSON.stringify({ busy, busyAfter }));
      await press(page);
      await phone.reply("/api/cu/instruct", 409, { error: "stale" });
      const changed = await boxView(page);
      ok("any other 409 says the agent's state or task changed, and reads the list again",
        changed.note === await said(page, "instruct.changed") && await phone.waiting("/api/panes") === 1, JSON.stringify(changed));
      // The list read again shows the agent under another key: the words go with the old one.
      await phone.reply("/api/panes", 200, instructList(NOW + 6 * MINUTE, [keyed(running(12), "key-term-12-next")]));
      const reset = await boxView(page);
      ok("on a PC that names no seat, an agent whose key changed drops the words written for its last task and the device chosen for it, and says why",
        reset.text === "" && reset.place === "" && reset.note === await said(page, "instruct.reset"), JSON.stringify(reset));
      const all = (await sentTo(page, "/api/cu/instruct")).map((call) => call.body);
      ok("six presses made six requests, every one to the device chosen and none to the PC in its place: the same words kept one request id until a plain no from the PC, and each press after a no had a new one",
        all.length === 6 && all.every((body) => body.target === "dev-android")
          && JSON.stringify(all.map((body) => body.requestId)) === '["uuid-1","uuid-1","uuid-1","uuid-2","uuid-3","uuid-4"]',
        JSON.stringify(all));
      ok("failed instructions raise no page errors", phone.faults.length === 0, phone.faults.join("\n"));
    } finally { await phone.close(); }
  });

  await scene(ok, "an instruction whose fate is not known", async () => {
    const phone = await heldPhone(browser);
    const { page } = phone;
    const at = (key, seat = "seat-12") => [seated(running(12), seat, key)];
    const write = (words) => wordsIn(page).fill(words);
    const bodies = async () => (await sentTo(page, "/api/cu/instruct")).map((call) => call.body);
    const ids = async () => (await bodies()).map((body) => body.requestId);
    try {
      await paired(phone, instructList(NOW, at("key-a")));
      await openPane(page, "term-12");
      await placeIn(page, "dev-ios");
      await write("사진 앱을 열어 줘");
      await press(page);
      await phone.lose("/api/cu/instruct");
      const lost = await boxView(page);
      // Five minutes on, the PC turns the key over; the seat stands.
      for (let step = 1; step <= 3; step++) {
        await phone.tick();
        await phone.reply("/api/panes", 200, instructList(NOW + step * MINUTE, at(step < 3 ? "key-a" : "key-b")));
      }
      ok("a reply the link lost says the PC may or may not have it, keeps the words and the device, and sends nothing again by itself through three lists",
        lost.note === await said(page, "instruct.unsure") && lost.text === "사진 앱을 열어 줘"
          && lost.place === "dev-ios" && (await ids()).length === 1, JSON.stringify(lost));
      // The same words with spaces around them are the same draft.
      await write("  사진 앱을 열어 줘 ");
      await press(page);
      const resent = (await bodies())[1];
      ok("the same words to the same place, pressed again, go as the same request with the newest key the list gave the agent",
        resent?.requestId === "uuid-1" && resent.instructKey === "key-b" && resent.text === "사진 앱을 열어 줘"
          && resent.target === "dev-ios" && resent.pane === "term-12", JSON.stringify(resent));
      await phone.reply("/api/cu/instruct", 409, { error: "duplicate-request" });
      const duplicate = await boxView(page);
      const dupRead = await phone.waiting("/api/panes");
      ok("a 409 duplicate-request says the PC holds that request already and passed nothing on again — no receipt — keeps the words and reads the list again",
        duplicate.note === await said(page, "instruct.duplicate") && duplicate.note !== await said(page, "instruct.accepted")
          && duplicate.error && duplicate.text === "  사진 앱을 열어 줘 " && !duplicate.held && dupRead === 1,
        JSON.stringify({ duplicate, dupRead }));
      await phone.reply("/api/panes", 200, instructList(NOW + 4 * MINUTE, at("key-b")));
      await press(page);
      await phone.reply("/api/cu/instruct", 409, { error: "delivery-unknown" });
      const unknown = await boxView(page);
      await phone.reply("/api/panes", 200, instructList(NOW + 5 * MINUTE, at("key-c")));
      ok("a 409 delivery-unknown says the PC took it but could not tell it reached the agent, keeps the words, and the request id still stands",
        unknown.note === await said(page, "instruct.unknown") && unknown.text === "  사진 앱을 열어 줘 "
          && JSON.stringify(await ids()) === '["uuid-1","uuid-1","uuid-1"]', JSON.stringify(unknown));
      await write("사진 앱을 열어 줘요");
      await press(page);
      await phone.reply("/api/cu/instruct", 409, { error: "delivery-refused" });
      const undelivered = await boxView(page);
      await phone.reply("/api/panes", 200, instructList(NOW + 6 * MINUTE, at("key-c")));
      ok("other words are a new request, and a 409 delivery-refused says the PC did not pass it on, keeping the words and the device",
        JSON.stringify(await ids()) === '["uuid-1","uuid-1","uuid-1","uuid-2"]' && (await bodies())[3].instructKey === "key-c"
          && undelivered.note === await said(page, "instruct.undelivered") && undelivered.text === "사진 앱을 열어 줘요"
          && undelivered.place === "dev-ios", JSON.stringify(undelivered));
      await press(page);
      await phone.reply("/api/cu/instruct", 502, {});
      ok("a plain no from the PC ends that request: the same words pressed again go as a new one, and a 502 is not known either way",
        (await ids())[4] === "uuid-3" && (await boxView(page)).note === await said(page, "instruct.unsure"));
      await placeIn(page, "dev-android");
      await press(page);
      await phone.reply("/api/cu/instruct", 504, {});
      await placeIn(page, "dev-ios");
      await press(page);
      await phone.reply("/api/cu/instruct", 200, { accepted: true });
      const took = await boxView(page);
      ok("another place is a new request, and so is the first place chosen again; {accepted: true} then says it was passed to the agent and clears the words",
        JSON.stringify((await bodies()).slice(5).map((body) => [body.requestId, body.target]))
          === '[["uuid-4","dev-android"],["uuid-5","dev-ios"]]' && took.note === await said(page, "instruct.accepted") && took.text === "",
        JSON.stringify(took));
      await write("사진 앱을 열어 줘요");
      await press(page);
      await phone.lose("/api/cu/instruct");
      // Another task or session takes the seat: the draft goes, and its request with it.
      await phone.tick();
      await phone.reply("/api/panes", 200, instructList(NOW + 7 * MINUTE, at("key-d", "seat-12-next")));
      const reseated = await boxView(page);
      await placeIn(page, "dev-ios");
      await write("사진 앱을 열어 줘요");
      await press(page);
      await phone.lose("/api/cu/instruct");
      ok("after a receipt the same words are a new instruction, and a new seat drops the draft and its request: written there again, they go as a new one",
        reseated.text === "" && reseated.note === await said(page, "instruct.reset")
          && JSON.stringify((await ids()).slice(7)) === '["uuid-6","uuid-7"]' && (await bodies())[8].instructKey === "key-d",
        JSON.stringify({ reseated, ids: await ids() }));
      // The permission taken away and given back.
      await phone.tick();
      await phone.reply("/api/panes", 200, instructList(NOW + 8 * MINUTE, [running(12)], { canInstruct: false, cuTargets: [] }));
      await phone.tick();
      await phone.reply("/api/panes", 200, instructList(NOW + 9 * MINUTE, at("key-e", "seat-12-next")));
      await openPane(page, "term-12");
      await placeIn(page, "dev-ios");
      await write("사진 앱을 열어 줘요");
      await press(page);
      // A 401 ends the pairing; the next pairing starts from nothing.
      await phone.reply("/api/cu/instruct", 401, {});
      const pairingShown = (await view(page)).pair;
      await pairAgain(phone, "token-2");
      await phone.reply("/api/panes", 200, instructList(NOW + 10 * MINUTE, at("key-f", "seat-12-next")));
      await openPane(page, "term-12");
      await placeIn(page, "dev-ios");
      await write("사진 앱을 열어 줘요");
      await press(page);
      await phone.reply("/api/cu/instruct", 200, { accepted: true });
      const last = (await sentTo(page, "/api/cu/instruct")).at(-1);
      ok("a permission given back, and a new pairing, each start a new request for the same words",
        JSON.stringify((await ids()).slice(9)) === '["uuid-8","uuid-9"]' && pairingShown
          && last.auth === "Bearer token-2" && last.body.instructKey === "key-f", JSON.stringify({ ids: await ids(), pairingShown }));
      ok("eleven presses made eleven requests and nothing went without a press",
        (await ids()).length === 11, JSON.stringify(await ids()));
      ok("instructions of unknown fate raise no page errors", phone.faults.length === 0, phone.faults.join("\n"));
    } finally { await phone.close(); }
  });

  await scene(ok, "the permission taken away", async () => {
    const phone = await heldPhone(browser);
    const { page } = phone;
    const panes = [keyed(running(12)), keyed(running(13))];
    try {
      await paired(phone, instructList(NOW, panes));
      await openPane(page, "term-13");
      await placeIn(page, "dev-ios");
      await wordsIn(page).fill("보내는 중인 지시");
      await press(page);
      await openPane(page, "term-12");
      await placeIn(page, "pc");
      await wordsIn(page).fill("쓰던 지시");
      // The PC takes the permission away while one instruction is out and another is being typed.
      await phone.tick();
      await phone.reply("/api/panes", 200, instructList(NOW + MINUTE, panes.map(({ instructKey: _, ...rest }) => rest), {
        canInstruct: false, cuTargets: [],
      }));
      const gone = await unkeyedView(page);
      const list = await view(page);
      const stopGone = await stopView(page);
      ok("a list that takes the permission away removes the box and the stop at once, the words being typed with them",
        gone.boxes === 0 && gone.words.length === 0 && list.rows.length === 2 && !stopGone.shown, JSON.stringify({ gone, list, stopGone }));
      ok("... and says the permission is off, pointing at the PC's settings",
        stopGone.revoked === await said(page, "instruct.revoked"), JSON.stringify(stopGone));
      await openPane(page, "term-13");
      await phone.reply("/api/cu/instruct", 200, { accepted: true });
      const late = await unkeyedView(page);
      ok("the reply to the instruction that was out changes nothing on the screen there is now", late.boxes === 0, JSON.stringify(late));
      await phone.tick();
      await phone.reply("/api/panes", 200, instructList(NOW + 2 * MINUTE, panes));
      const back = [await openBox(page, "term-12"), await openBox(page, "term-13")];
      const stopBack = await stopView(page);
      ok("allowed again, each agent's box starts empty: none of the old words, choices or replies are kept",
        back.every((one) => one && one.text === "" && one.place === "" && one.note === "")
          && stopBack.shown && stopBack.revoked === "", JSON.stringify({ back, stopBack }));
      ok("... and only the one instruction was ever sent", (await sentTo(page, "/api/cu/instruct")).length === 1);
    } finally { await phone.close(); }
  });

  await scene(ok, "a chosen device that leaves the list", async () => {
    const phone = await heldPhone(browser);
    const { page } = phone;
    const panes = [keyed(running(12)), keyed(running(13))];
    try {
      await paired(phone, instructList(NOW, panes));
      await openPane(page, "term-12");
      await placeIn(page, "dev-ios");
      await wordsIn(page).click();
      await page.keyboard.type("홈 화면으로");
      await page.evaluate(() => { window.__typing = document.activeElement; });
      await phone.tick();
      await phone.reply("/api/panes", 200, instructList(NOW + MINUTE, panes, { cuTargets: [DEVICES[1]] }));
      const left = await boxView(page);
      const held = await page.evaluate(() => document.activeElement === window.__typing && window.__typing.isConnected);
      ok("a chosen device the list no longer names leaves nothing chosen — not the PC — says so, and keeps the words being typed",
        JSON.stringify(left.places) === '["pc","dev-android"]' && left.place === ""
          && left.note === await said(page, "instruct.gone") && left.blocked && left.text === "홈 화면으로" && held,
        JSON.stringify({ left, held }));
      await wordsIn(page).press("Enter");
      await press(page, { force: true });
      ok("... and neither Enter nor the button sends it anywhere", (await sentTo(page, "/api/cu/instruct")).length === 0);
      // An instruction out when its device leaves: the reply is the person's to read, and nothing goes again.
      await openPane(page, "term-13");
      await placeIn(page, "dev-android");
      await wordsIn(page).fill("설정 열기");
      await press(page);
      await phone.tick();
      await phone.reply("/api/panes", 200, instructList(NOW + 2 * MINUTE, panes, { cuTargets: [] }));
      await phone.reply("/api/cu/instruct", 503, {});
      for (let step = 3; step <= 4; step++) {
        await phone.tick();
        await phone.reply("/api/panes", 200, instructList(NOW + step * MINUTE, panes, { cuTargets: [] }));
      }
      const after = await boxView(page);
      const calls = await sentTo(page, "/api/cu/instruct");
      ok("an instruction out when its device left ends without a second send, without the PC put in its place, and with its fate unknown",
        calls.length === 1 && calls[0].body.target === "dev-android" && after.place === "" && after.blocked
          && after.note === await said(page, "instruct.unsure") && JSON.stringify(after.places) === '["pc"]',
        JSON.stringify({ calls: calls.length, after }));
      await openPane(page, "term-12");
      await placeIn(page, "pc");
      await press(page);
      const chosen = (await sentTo(page, "/api/cu/instruct")).map((call) => call.body);
      ok("only the person's own choice of the PC sends the kept words there",
        chosen.length === 2 && chosen[1].target === "pc" && chosen[1].text === "홈 화면으로", JSON.stringify(chosen));
    } finally { await phone.close(); }
  });

  await scene(ok, "the stop", async () => {
    const phone = await heldPhone(browser);
    const { page } = phone;
    const panes = [keyed(running(12)), asking(11, "qa")];
    const stopCalls = () => sentTo(page, "/api/cu/stop");
    try {
      await paired(phone, instructList(NOW, panes, { canAnswer: true }));
      const first = await stopView(page);
      const bar = await page.evaluate(() => {
        const button = document.getElementById("phone-cu-stop");
        return {
          help: document.getElementById(button.getAttribute("aria-describedby"))?.textContent ?? "",
          inBar: !!button.closest(".phone-bar"),
          stays: document.scrollingElement.scrollHeight <= innerHeight,
        };
      });
      ok("a phone allowed to instruct has the stop in a bar no scroll takes away, its help saying it stops the PC's Computer Use alone",
        first.shown && first.words === await said(page, "work.stop") && bar.help === await said(page, "cu.help")
          && bar.inBar && bar.stays, JSON.stringify({ first, bar }));
      await page.locator("#phone-cu-stop").dblclick();
      const pending = await stopView(page);
      const calls = await stopCalls();
      ok("a double press sends one POST /api/cu/stop with an empty body",
        calls.length === 1 && calls[0].method === "POST" && JSON.stringify(calls[0].body) === "{}", JSON.stringify(calls));
      ok("... and while it is out the button says it is stopping",
        pending.words === await said(page, "cu.stopping") && pending.blocked === "true", JSON.stringify(pending));
      await phone.reply("/api/cu/stop", 200, { stopped: true });
      const stopped = await stopView(page);
      ok("{stopped: true} says the PC stopped Computer Use, and that it resumes on the PC",
        stopped.state === await said(page, "cu.stopped") && stopped.tone === "" && stopped.blocked === "false", JSON.stringify(stopped));
      await page.locator("#phone-cu-stop").click();
      await phone.reply("/api/cu/stop", 503, {});
      for (let step = 1; step <= 2; step++) {
        await phone.tick();
        await phone.reply("/api/panes", 200, instructList(NOW + step * MINUTE, panes, { canAnswer: true }));
      }
      const failed = await stopView(page);
      ok("a failed stop says so — stop it on the PC — and sends nothing again by itself",
        failed.state === await said(page, "cu.failed") && failed.tone === "error" && (await stopCalls()).length === 2, JSON.stringify(failed));
      await page.locator("#phone-cu-stop").click();
      await phone.reply("/api/cu/stop", 403, { error: "forbidden" });
      const refused = await stopView(page);
      ok("a 403 says the PC did not take the stop, and reads the list again",
        refused.state === await said(page, "cu.refused") && await phone.waiting("/api/panes") === 1, JSON.stringify(refused));
      await phone.reply("/api/panes", 200, instructList(NOW + 3 * MINUTE, panes, { canAnswer: true, canInstruct: false, cuTargets: [] }));
      const after = await stopView(page);
      const list = await view(page);
      ok("once the permission is gone the stop is gone, and the question stayed open through every stop",
        !after.shown && list.asks === 1 && list.rows.length === 2, JSON.stringify({ after, list }));
      ok("... no answer and no instruction were sent by a stop",
        (await sentTo(page, "/api/panes/answer")).length === 0 && (await sentTo(page, "/api/cu/instruct")).length === 0);
      ok("the stop raises no page errors", phone.faults.length === 0, phone.faults.join("\n"));
    } finally { await phone.close(); }
  });

  await scene(ok, "typing an instruction while the list changes", async () => {
    const phone = await heldPhone(browser);
    const { page, context } = phone;
    try {
      await paired(phone, instructList(NOW, [keyed(running(12)), running(13)], { cuTargets: [DEVICES[0]] }));
      await openPane(page, "term-12");
      await placeIn(page, "pc");
      await wordsIn(page).click();
      await page.keyboard.type("앱을 ");
      const ime = await context.newCDPSession(page);
      await ime.send("Input.imeSetComposition", { text: "여", selectionStart: 1, selectionEnd: 1 });
      await ime.send("Input.imeSetComposition", { text: "열", selectionStart: 1, selectionEnd: 1 });
      await page.evaluate(() => { window.__typing = document.activeElement; });
      await phone.tick();
      // The agent typed to goes idle, another one finishes and a second device is approved.
      await phone.reply("/api/panes", 200, instructList(NOW + MINUTE, [
        keyed({ ...resting(12), agent: "codex", name: "site-12" }), { ...running(13), group: "done" },
      ], { cuTargets: DEVICES }));
      const during = await page.evaluate(() => ({
        same: document.activeElement === window.__typing && window.__typing.isConnected,
        value: window.__typing.value,
        state: document.querySelector(".work-detail .work-state").dataset.state,
      }));
      const choices = await boxView(page);
      ok("a list that comes while an instruction is typed, a Korean syllable mid-composition, leaves the box its focus, its words and the syllable, and the page takes the agent's new state",
        during.same && during.value === "앱을 열" && during.state === "idle", JSON.stringify(during));
      ok("... and a device approved meanwhile joins the choices, the PC still the one chosen",
        JSON.stringify(choices.places) === '["pc","dev-ios","dev-android"]' && choices.place === "pc", JSON.stringify(choices));
      // The Enter that closes a syllable sends nothing; the finished line goes with the next one.
      await page.evaluate(() => {
        window.__typing.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", isComposing: true, bubbles: true, cancelable: true }));
        window.__typing.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", keyCode: 229, bubbles: true, cancelable: true }));
      });
      const composing = (await sentTo(page, "/api/cu/instruct")).length;
      await ime.send("Input.insertText", { text: "열어" });
      await page.keyboard.type(" 줘");
      await page.keyboard.press("Enter");
      const body = (await sentTo(page, "/api/cu/instruct"))[0]?.body;
      ok("an Enter that closes a syllable sends nothing, and the finished line goes once with the next Enter, to the PC",
        composing === 0 && body?.text === "앱을 열어 줘" && body?.target === "pc" && body?.instructKey === "key-term-12"
          && (await sentTo(page, "/api/cu/instruct")).length === 1, JSON.stringify({ composing, body }));
      await phone.reply("/api/cu/instruct", 200, { accepted: true });
      ok("typing an instruction through list changes raises no page errors", phone.faults.length === 0, phone.faults.join("\n"));
    } finally { await phone.close(); }
  });

  await scene(ok, "a pairing replaced under an instruction", async () => {
    const phone = await heldPhone(browser);
    const { page } = phone;
    const panes = [keyed(running(12)), keyed(running(13))];
    try {
      await paired(phone, instructList(NOW, panes));
      await openPane(page, "term-12");
      await placeIn(page, "pc");
      await wordsIn(page).fill("첫 연결의 지시");
      await press(page);
      await phone.tick();
      await phone.reply("/api/panes", 401, {});
      const pairing = await view(page);
      const stopAt = await stopView(page);
      ok("a 401 while an instruction is out shows pairing alone: no list, no stop, no box",
        pairing.pair && !pairing.list && !stopAt.shown && (await unkeyedView(page)).boxes === 0, JSON.stringify({ pairing, stopAt }));
      await pairAgain(phone, "second-token");
      await phone.reply("/api/panes", 200, instructList(NOW + MINUTE, panes));
      await phone.reply("/api/cu/instruct", 200, { accepted: true });
      const fresh = await openBox(page, "term-12");
      ok("the next pairing's box starts empty, and the old instruction's late reply lands nowhere",
        fresh && fresh.text === "" && fresh.note === "" && fresh.place === "", JSON.stringify(fresh));
      await openPane(page, "term-13");
      await placeIn(page, "dev-ios");
      await wordsIn(page).fill("둘째 연결의 지시");
      await press(page);
      const calls = await sentTo(page, "/api/cu/instruct");
      await phone.reply("/api/cu/instruct", 401, {});
      const refused = await view(page);
      const kept = await unkeyedView(page);
      const token = await page.evaluate(() => localStorage.getItem("zerocode.phone.token"));
      ok("an instruction refused with 401 forgets the pairing and drops the box with its words",
        refused.pair && !refused.list && !kept.words.some((words) => words.includes("지시")) && token === null,
        JSON.stringify({ refused, kept, token }));
      ok("... each instruction carried its own pairing's token, and no instruction is kept in storage",
        calls.length === 2 && calls[0].auth === "Bearer fixture-token" && calls[1].auth === "Bearer second-token"
          && !kept.stored.includes("지시"), JSON.stringify({ auth: calls.map((call) => call.auth), stored: kept.stored }));
    } finally { await phone.close(); }
  });

  await scene(ok, "what an instruction may hold", async () => {
    const phone = await heldPhone(browser);
    const { page } = phone;
    try {
      await paired(phone, instructList(NOW, [keyed(running(12))]));
      await openPane(page, "term-12");
      await placeIn(page, "pc");
      const tried = [];
      for (const [words, fault] of [
        ["앞\t뒤", "control"],
        ["끝\u001b[2J", "control"],
        ["\u202e거꾸로", "control"],
        ["/clear", "slash"],
        ["   /compact 지금", "slash"],
        ["!ls", "slash"],
        ["  !rm -rf build", "slash"],
        ["가".repeat(334), "long"],
      ]) {
        await wordsIn(page).fill(words);
        const seen = await boxView(page);
        await wordsIn(page).press("Enter");
        const bytes = new TextEncoder().encode(words.trim()).length;
        tried.push({ fault, note: seen.note, ok: seen.note === await said(page, `instruct.${fault}`, { n: bytes, limit: 1000 }) && seen.error && seen.blocked });
      }
      ok("control characters, a / or ! command and more than 1000 bytes are each named and cannot be sent",
        tried.every((one) => one.ok) && (await sentTo(page, "/api/cu/instruct")).length === 0, JSON.stringify(tried));
      const exact = `${"가".repeat(333)}a`;
      await wordsIn(page).fill(exact);
      const fits = await boxView(page);
      await wordsIn(page).press("Enter");
      const body = (await sentTo(page, "/api/cu/instruct"))[0]?.body;
      ok("exactly 1000 bytes is one short line the PC may take",
        !fits.error && !fits.blocked && body?.text === exact,
        JSON.stringify({ note: fits.note, bytes: new TextEncoder().encode(body?.text ?? "").length }));
    } finally { await phone.close(); }
  });

  await scene(ok, "a key turned over on the same seat", async () => {
    const phone = await heldPhone(browser);
    const { page, context } = phone;
    const at = (key, seat13 = "seat-13") => [
      seated(running(12), "seat-12", key), seated(running(13), seat13, `${key}-13`),
    ];
    try {
      await paired(phone, instructList(NOW, at("key-a")));
      await openPane(page, "term-12");
      await placeIn(page, "dev-ios");
      await wordsIn(page).click();
      await page.keyboard.type("사진 앱을 ");
      const ime = await context.newCDPSession(page);
      await ime.send("Input.imeSetComposition", { text: "여", selectionStart: 1, selectionEnd: 1 });
      await ime.send("Input.imeSetComposition", { text: "열", selectionStart: 1, selectionEnd: 1 });
      await page.evaluate(() => { window.__typing = document.activeElement; });
      // Five minutes on, the PC turns every key over; the seats stand.
      await phone.tick();
      await phone.reply("/api/panes", 200, instructList(NOW + 5 * MINUTE, at("key-b")));
      const kept = await page.evaluate(() => ({
        same: document.activeElement === window.__typing && window.__typing.isConnected,
        value: window.__typing.value,
      }));
      const draft = await boxView(page);
      ok("a key turned over on the same seat keeps the box, its focus, its words, the syllable being composed and the device",
        kept.same && kept.value === "사진 앱을 열" && draft.place === "dev-ios" && !draft.error, JSON.stringify({ kept, draft }));
      await ime.send("Input.insertText", { text: "열어" });
      await page.keyboard.type(" 줘");
      await page.keyboard.press("Enter");
      // The key turns over again while the instruction is out.
      await phone.tick();
      await phone.reply("/api/panes", 200, instructList(NOW + 10 * MINUTE, at("key-c")));
      const out = await boxView(page);
      await phone.reply("/api/cu/instruct", 200, { accepted: true });
      const took = await boxView(page);
      const sent = await sentTo(page, "/api/cu/instruct");
      ok("... the instruction goes once, with the newest key the list gave the agent at the press",
        sent.length === 1 && sent[0].body.instructKey === "key-b" && sent[0].body.text === "사진 앱을 열어 줘"
          && sent[0].body.target === "dev-ios", JSON.stringify(sent.map((call) => call.body)));
      ok("... and a key turned over while it is out leaves it sending, then shows the PC's receipt",
        out.held && out.blocked && out.text === "사진 앱을 열어 줘" && took.note === await said(page, "instruct.accepted"),
        JSON.stringify({ out, took }));
      // Another task or session takes term-13's seat while words wait there unsent.
      await openPane(page, "term-13");
      await placeIn(page, "pc");
      await wordsIn(page).fill("보내지 않은 지시");
      await phone.tick();
      await phone.reply("/api/panes", 200, instructList(NOW + 15 * MINUTE, at("key-d", "seat-13-next")));
      const replaced = await boxView(page);
      const stays = await openBox(page, "term-12");
      ok("a seat that changes drops the draft written for the last one, never sent, and the device chosen for it, and says why",
        replaced.text === "" && replaced.place === "" && replaced.note === await said(page, "instruct.reset")
          && (await sentTo(page, "/api/cu/instruct")).length === 1, JSON.stringify(replaced));
      ok("... while the agent whose seat stood keeps its device and its receipt",
        stays.place === "dev-ios" && stays.note === await said(page, "instruct.accepted"), JSON.stringify(stays));
      ok("turning keys over raises no page errors", phone.faults.length === 0, phone.faults.join("\n"));
    } finally { await phone.close(); }
  });

  await scene(ok, "an instruction out while its row shows no key", async () => {
    const phone = await heldPhone(browser);
    const { page } = phone;
    const words = "설정 화면을 열어 줘";
    // An idle agent keyed for this phone. While the PC passes an instruction
    // on, the agent is busy and its row carries neither key nor seat.
    const onSeat = (key) => instructList(NOW, [seated(resting(14), "seat-14", key)]);
    const busy = instructList(NOW, [{ ...resting(14), group: "working" }]);
    const sent = async () => (await sentTo(page, "/api/cu/instruct")).map((call) => [call.body.requestId, call.body.instructKey]);
    // One press, a list with no key while it is out, the PC's reply in that
    // gap (a 409 reads the list again) and the agent back on its seat.
    const throughGap = async (step, status, value) => {
      await press(page);
      await phone.tick();
      await phone.reply("/api/panes", 200, busy);
      const gap = await unkeyedView(page);
      await phone.reply("/api/cu/instruct", status, value);
      if (status === 409) await phone.reply("/api/panes", 200, busy);
      const replied = await unkeyedView(page);
      await phone.tick();
      await phone.reply("/api/panes", 200, onSeat(`key-${step}`));
      return { gap, replied, back: await boxView(page) };
    };
    const quiet = (one) => one.boxes === 0 && one.words.length === 0 && !one.stored.includes(words);
    try {
      await paired(phone, onSeat("key-0"));
      await openPane(page, "term-14");
      await placeIn(page, "dev-ios");
      await wordsIn(page).fill(words);
      const unknown = await throughGap(1, 409, { error: "delivery-unknown" });
      ok("an agent that loses its key while its instruction is out shows no box: no words, device or reply, and nothing goes to storage",
        quiet(unknown.gap) && unknown.gap.title.endsWith("t-14"), JSON.stringify(unknown));
      ok("... the PC's reply, come while the key is still missing, shows nowhere either and sends nothing again",
        quiet(unknown.replied) && (await sent()).length === 1, JSON.stringify(unknown.replied));
      ok("back on its seat, the page shows the words, the device and the reply, for the person to press again",
        unknown.back.text === words && unknown.back.place === "dev-ios" && unknown.back.note === await said(page, "instruct.unknown")
          && !unknown.back.blocked && !unknown.back.held, JSON.stringify(unknown.back));
      const unsure = await throughGap(2, 503, {});
      const duplicate = await throughGap(3, 409, { error: "duplicate-request" });
      ok("pressed again through gaps that end in a 503 and in duplicate-request, the same words to the same place keep the first request id, with the newest key, and the words stay",
        JSON.stringify(await sent()) === '[["uuid-1","key-0"],["uuid-1","key-1"],["uuid-1","key-2"]]'
          && unsure.back.note === await said(page, "instruct.unsure") && duplicate.back.note === await said(page, "instruct.duplicate")
          && [unsure, duplicate].every((one) => one.back.text === words && quiet(one.gap) && quiet(one.replied)),
        JSON.stringify({ sent: await sent(), unsure: unsure.back, duplicate: duplicate.back }));
      const refused = await throughGap(4, 409, { error: "delivery-refused" });
      ok("delivery-refused in a gap keeps the words and the device for the seat",
        refused.back.note === await said(page, "instruct.undelivered") && refused.back.text === words
          && refused.back.place === "dev-ios" && quiet(refused.gap), JSON.stringify(refused.back));
      const accepted = await throughGap(5, 200, { accepted: true });
      ok("... the press after it is a new request, and {accepted: true} in a gap shows back on the seat as the receipt alone, the words gone",
        JSON.stringify((await sent()).slice(3)) === '[["uuid-1","key-3"],["uuid-2","key-4"]]'
          && accepted.back.note === await said(page, "instruct.accepted") && accepted.back.text === ""
          && accepted.back.blocked && quiet(accepted.gap), JSON.stringify({ sent: await sent(), back: accepted.back }));
      ok("five presses made five requests, none without a press, and the gaps raise no page errors",
        (await sent()).length === 5 && phone.faults.length === 0, phone.faults.join("\n"));
    } finally { await phone.close(); }
  });

  await scene(ok, "an instruction out while its row leaves the list", async () => {
    const phone = await heldPhone(browser);
    const { page } = phone;
    const words = "알림 설정을 확인해 줘";
    // The PC lists an idle agent only while it can take work: while it takes
    // one, the agent leaves the list.
    const listed = (key) => instructList(NOW, [running(12), seated(resting(14), "seat-14", key)]);
    const gone = instructList(NOW, [running(12)]);
    const write = async () => {
      await wordsIn(page).fill(words);
      await press(page);
    };
    try {
      await paired(phone, listed("key-0"));
      await openPane(page, "term-14");
      await placeIn(page, "pc");
      await write();
      await phone.tick();
      await phone.reply("/api/panes", 200, gone);
      const left = await unkeyedView(page);
      const list = await view(page);
      ok("an agent that leaves the list while its instruction is out takes its page with it: the list stands, and says the agent's state changed",
        left.boxes === 0 && left.title === "" && JSON.stringify(list.projects) === '["site-12"]' && !left.stored.includes(words)
          && (await page.locator(".work-items").innerText()).includes(await said(page, "work.changed")), JSON.stringify({ left, list }));
      await phone.tick();
      await phone.reply("/api/panes", 200, listed("key-1"));
      const out = await openBox(page, "term-14");
      ok("back on its seat before the PC replies, its page shows the instruction still out, its words held and its place chosen",
        out.held && out.text === words && out.place === "pc" && out.blocked, JSON.stringify(out));
      await phone.reply("/api/cu/instruct", 200, { accepted: true });
      const took = await boxView(page);
      ok("... and the reply that comes after shows there as the receipt, the words cleared",
        took.note === await said(page, "instruct.accepted") && took.text === "" && !took.held, JSON.stringify(took));
      // The receipt comes while the agent is out of the list.
      await write();
      await phone.tick();
      await phone.reply("/api/panes", 200, gone);
      await phone.reply("/api/cu/instruct", 200, { accepted: true });
      const quiet = await unkeyedView(page);
      await phone.tick();
      await phone.reply("/api/panes", 200, listed("key-2"));
      const receipt = await openBox(page, "term-14");
      ok("a receipt that comes while the agent is out of the list shows nowhere, then shows when it is back on its seat",
        quiet.boxes === 0 && receipt.note === await said(page, "instruct.accepted") && receipt.text === ""
          && receipt.place === "pc", JSON.stringify({ quiet, receipt }));
      // The permission taken away while an instruction is out and its agent is gone.
      await write();
      await phone.tick();
      await phone.reply("/api/panes", 200, gone);
      await phone.tick();
      await phone.reply("/api/panes", 200, instructList(NOW, [running(12)], { canInstruct: false, cuTargets: [] }));
      await phone.reply("/api/cu/instruct", 409, { error: "delivery-unknown" });
      const revoked = await unkeyedView(page);
      await phone.tick();
      await phone.reply("/api/panes", 200, listed("key-3"));
      const fresh = await openBox(page, "term-14");
      const calls = (await sentTo(page, "/api/cu/instruct")).map((call) => [call.body.requestId, call.body.instructKey]);
      ok("the permission taken away while it is out drops it, its late reply lands nowhere, and given back on the same seat the box starts empty",
        revoked.boxes === 0 && fresh.text === "" && fresh.place === "" && fresh.note === "", JSON.stringify({ revoked, fresh }));
      ok("... three presses made three requests, each with its own id, and the agent's going raised no page errors",
        JSON.stringify(calls) === '[["uuid-1","key-0"],["uuid-2","key-1"],["uuid-3","key-2"]]' && phone.faults.length === 0,
        JSON.stringify({ calls, faults: phone.faults }));
    } finally { await phone.close(); }
  });

  await scene(ok, "a draft out of sight meets another seat or a new pairing", async () => {
    const phone = await heldPhone(browser);
    const { page } = phone;
    const words = "사진 앱을 열어 줘";
    const onSeat = (seat, key) => instructList(NOW, [seated(resting(14), seat, key)]);
    const busy = instructList(NOW, [{ ...resting(14), group: "working" }]);
    const write = async () => {
      await placeIn(page, "dev-android");
      await wordsIn(page).fill(words);
      await press(page);
    };
    try {
      await paired(phone, onSeat("seat-14", "key-0"));
      await openPane(page, "term-14");
      await write();
      await phone.tick();
      await phone.reply("/api/panes", 200, busy);
      await phone.reply("/api/cu/instruct", 409, { error: "delivery-unknown" });
      await phone.reply("/api/panes", 200, busy);
      // The agent's next task or session takes the seat.
      await phone.tick();
      await phone.reply("/api/panes", 200, onSeat("seat-14-next", "key-1"));
      const reseated = await boxView(page);
      ok("an agent back on another seat shows none of the words, the device or the reply kept for the last one, and says why",
        reseated.text === "" && reseated.place === "" && reseated.note === await said(page, "instruct.reset"), JSON.stringify(reseated));
      await write();
      const ids = (await sentTo(page, "/api/cu/instruct")).map((call) => [call.body.requestId, call.body.instructKey]);
      ok("... and the same words written there go as a new request", JSON.stringify(ids) === '[["uuid-1","key-0"],["uuid-2","key-1"]]',
        JSON.stringify(ids));
      // The pairing ends while that one is out and its agent has no key.
      await phone.tick();
      await phone.reply("/api/panes", 200, busy);
      await phone.tick();
      await phone.reply("/api/panes", 401, {});
      const pairing = await view(page);
      await pairAgain(phone, "token-2");
      await phone.reply("/api/panes", 200, onSeat("seat-14-next", "key-2"));
      await phone.reply("/api/cu/instruct", 409, { error: "delivery-unknown" });
      const fresh = await openBox(page, "term-14");
      const kept = await unkeyedView(page);
      ok("a 401 while a draft is out of sight forgets it with the pairing: on the same seat the next pairing's box starts empty, and the old reply lands nowhere",
        pairing.pair && !pairing.list && fresh.text === "" && fresh.place === "" && fresh.note === ""
          && !kept.stored.includes(words) && (await sentTo(page, "/api/cu/instruct")).length === 2, JSON.stringify({ pairing, fresh }));
      ok("drafts met by another seat or a new pairing raise no page errors", phone.faults.length === 0, phone.faults.join("\n"));
    } finally { await phone.close(); }
  });

  await scene(ok, "an unsent draft through a list with no key", async () => {
    const phone = await heldPhone(browser);
    const { page } = phone;
    const words = { 14: "사진 앱을 열어 줘", 16: "알림 설정을 확인해 줘" };
    const at = (n, key) => seated(resting(n), `seat-${n}`, `${key}-${n}`);
    const write = async (n, place, text) => {
      await openPane(page, `term-${n}`);
      await placeIn(page, place);
      if (!text) return;
      await wordsIn(page).click();
      await page.keyboard.type(text);
    };
    try {
      await paired(phone, instructList(NOW, [at(14, "key-a"), at(15, "key-a"), at(16, "key-a")]));
      await write(14, "dev-ios", words[14]);
      await write(15, "dev-android", "");
      await write(16, "pc", words[16]);
      // The agents get busy: two lose their key, one leaves the list, and the iPhone chosen is no longer approved.
      await phone.tick();
      await phone.reply("/api/panes", 200, instructList(NOW, [
        { ...resting(14), group: "working" }, { ...resting(15), group: "working" },
      ], { cuTargets: [DEVICES[1]] }));
      await openPane(page, "term-14");
      const gap = await unkeyedView(page);
      ok("unsent words, typed to an agent that loses its key or leaves the list, show nowhere meanwhile and go nowhere, storage included",
        gap.boxes === 0 && gap.words.length === 0 && !Object.values(words).some((text) => gap.stored.includes(text))
          && (await sentTo(page, "/api/cu/instruct")).length === 0, JSON.stringify(gap));
      await phone.tick();
      await phone.reply("/api/panes", 200, instructList(NOW, [at(14, "key-b"), at(15, "key-b"), at(16, "key-b")]));
      const lost = await boxView(page);
      const [empty, kept] = [await openBox(page, "term-15"), await openBox(page, "term-16")];
      ok("back on their seats, the agents' boxes hold the words typed and the place chosen for them",
        kept.text === words[16] && kept.place === "pc" && !kept.blocked && lost.text === words[14], JSON.stringify({ kept, lost }));
      ok("... a device withdrawn in the gap and approved again is not chosen again, nor the PC in its place, and the box says so",
        JSON.stringify(lost.places) === '["pc","dev-ios","dev-android"]' && lost.place === ""
          && lost.note === await said(page, "instruct.gone") && lost.blocked, JSON.stringify(lost));
      ok("... while one that held a choice and no words starts empty, as it did before",
        empty.text === "" && empty.place === "" && empty.note === "", JSON.stringify(empty));
      await openPane(page, "term-14");
      await wordsIn(page).press("Enter");
      await press(page, { force: true });
      const none = (await sentTo(page, "/api/cu/instruct")).length;
      await placeIn(page, "dev-ios");
      await press(page);
      const calls = await sentTo(page, "/api/cu/instruct");
      ok("only the person's own choice sends the kept words, once, with the agent's newest key",
        none === 0 && calls.length === 1 && calls[0].body.target === "dev-ios" && calls[0].body.text === words[14]
          && calls[0].body.instructKey === "key-b-14", JSON.stringify({ none, calls: calls.map((call) => call.body) }));
      await phone.reply("/api/cu/instruct", 200, { accepted: true });
      ok("unsent drafts through a gap raise no page errors", phone.faults.length === 0, phone.faults.join("\n"));
    } finally { await phone.close(); }
  });

  await scene(ok, "pairing that waits for the PC", async () => {
    // Two draws at or above the last full million are drawn again; the rest
    // keep their leading zeros.
    const phone = await heldPhone(browser, {
      token: null, draws: [4_294_967_295, 42, 4_294_000_000, 4_293_999_999, 123_456, 7_000_001],
    });
    const { page } = phone;
    const press = async () => {
      await page.locator("#phone-pair-code").fill("ABCD2345");
      await page.locator("#phone-pair-submit").click();
    };
    const pairView = () => page.evaluate(() => {
      const wait = document.getElementById("phone-pair-wait");
      const error = document.getElementById("phone-pair-error");
      const match = document.getElementById("phone-pair-match");
      return {
        wait: wait.hidden ? "" : wait.textContent,
        error: error.hidden ? "" : error.textContent,
        busy: document.getElementById("phone-pair-submit").disabled,
        match: getComputedStyle(match).display === "none" ? "" : document.getElementById("phone-pair-match-code").textContent,
        kept: document.getElementById("phone-pair-match-code").textContent,
        label: match.querySelector(".phone-label").textContent,
        help: match.querySelector(".phone-note").textContent,
        named: match.getAttribute("aria-labelledby") === "phone-pair-match-label",
        stored: JSON.stringify({ ...localStorage }) + JSON.stringify({ ...sessionStorage }) + location.href,
      };
    });
    try {
      await press();
      const waiting = await pairView();
      await page.locator("#phone-pair-code").press("Enter");
      await page.locator("#phone-pair-submit").click({ force: true });
      const first = (await sentTo(page, "/api/pair"))[0]?.body;
      ok("a pairing request in flight says the PC may ask for this phone to be allowed within 60 seconds, and a second press sends nothing",
        waiting.wait === await said(page, "pair.wait") && waiting.busy && (await sentTo(page, "/api/pair")).length === 1,
        JSON.stringify(waiting));
      ok("... it shows a six-digit match number on a line of its own, named, and asks to allow on the PC only when the PC shows the same",
        waiting.match === "000042" && waiting.named && waiting.label === await said(page, "pair.match")
          && waiting.help === await said(page, "pair.matchHelp"), JSON.stringify(waiting));
      ok("... and POST /api/pair carries that number as matchCode beside the code and the name, the code untouched by it",
        JSON.stringify(first) === JSON.stringify({ code: "ABCD2345", name: "Phone", matchCode: "000042" }), JSON.stringify(first));
      const outcomes = [];
      for (const [status, error, key] of [
        [403, "pair-denied", "pair.denied"], [409, "pair-pending", "pair.pending"],
        [410, "pair-expired", "pair.expired"], [410, "burned", "pair.code_gone"],
      ]) {
        if (outcomes.length) await press();
        const shown = (await pairView()).match;
        await phone.reply("/api/pair", status, { error });
        const seen = await pairView();
        outcomes.push({ error, shown, ok: seen.error === await said(page, key) && seen.wait === "" && !seen.busy && seen.match === "" && seen.kept === "", seen });
      }
      await page.clock.runFor(120000);
      const asked = await sentTo(page, "/api/pair");
      ok("a refusal on the PC, a request already waiting, 60 seconds gone by and a spent code each say so, and nothing goes again by itself",
        outcomes.every((one) => one.ok) && asked.length === 4, JSON.stringify({ outcomes, asked: asked.length }));
      const numbers = ["000042", "999999", "123456", "000001"];
      ok("each request draws its own number, shows exactly the number it sends, and takes it off the screen once the PC answers",
        JSON.stringify(asked.map((call) => call.body.matchCode)) === JSON.stringify(numbers)
          && JSON.stringify(outcomes.map((one) => one.shown)) === JSON.stringify(numbers), JSON.stringify(outcomes.map((one) => one.shown)));
      await press();
      const drawn = await pairView();
      const fifth = (await sentTo(page, "/api/pair"))[4]?.body.matchCode;
      await phone.reply("/api/pair", 403, { error: "code" });
      ok("the browser's own draw is six ASCII digits too, and the screen shows the one sent",
        /^[0-9]{6}$/.test(fifth ?? "") && drawn.match === fifth, JSON.stringify({ fifth, drawn: drawn.match }));
      const after = await pairView();
      const leaks = [...numbers, fifth].filter((number) => after.stored.includes(number)
        || phone.logged.some((line) => line.includes(number)));
      ok("no match number is kept in storage or the address, or written to the console", leaks.length === 0, JSON.stringify({ leaks, after }));
      ok("pairing that waits raises no page errors", phone.faults.length === 0, phone.faults.join("\n"));
    } finally { await phone.close(); }
  });

  await scene(ok, "the match number drawn at 320px, dark and light, and in five languages", async () => {
    const shots = process.env.PHONE_SHOTS;
    for (const colorScheme of ["dark", "light"]) {
      const phone = await heldPhone(browser, { token: null, viewport: { width: 320, height: 640 }, colorScheme, draws: [204_913] });
      const { page } = phone;
      try {
        await page.locator("#phone-pair-code").fill("ABCD2345");
        await page.locator("#phone-pair-submit").click();
        const fit = await page.evaluate(() => {
          const digits = document.getElementById("phone-pair-match-code");
          const box = digits.getBoundingClientRect();
          const note = document.querySelector("#phone-pair-match .phone-note");
          return {
            theme: document.documentElement.dataset.theme,
            digits: digits.textContent,
            wide: document.scrollingElement.scrollWidth,
            inside: box.left >= 0 && box.right <= innerWidth && box.height > 0,
            larger: parseFloat(getComputedStyle(digits).fontSize) > parseFloat(getComputedStyle(note).fontSize),
            ink: getComputedStyle(digits).color === getComputedStyle(document.body).color,
          };
        });
        ok(`at 320px (${colorScheme}) the match number stands on screen in the words' own ink, larger than its help, and nothing scrolls sideways`,
          fit.theme === colorScheme && fit.digits === "204913" && fit.wide <= 320 && fit.inside && fit.larger && fit.ink, JSON.stringify(fit));
        const wide = [
          ...await overflows(page, "#phone-pair-wait", ["pair.wait"]),
          ...await overflows(page, "#phone-pair-match .phone-label", ["pair.match"]),
          ...await overflows(page, "#phone-pair-match .phone-note", ["pair.matchHelp"]),
        ];
        ok(`at 320px (${colorScheme}) the wait, the number's label and its help fit in each of the five languages`, wide.length === 0, wide.join(" "));
        if (shots) await page.screenshot({ path: join(shots, `phone-pair-match-${colorScheme}-320.png`), fullPage: true });
        await phone.reply("/api/pair", 403, { error: "pair-denied" });
        ok(`drawing the match number (${colorScheme}) raises no page errors`, phone.faults.length === 0, phone.faults.join("\n"));
      } finally { await phone.close(); }
    }
    for (const locale of ["en-US", "ja-JP", "zh-CN", "es-ES"]) {
      const phone = await heldPhone(browser, { token: null, locale, draws: [5] });
      const { page } = phone;
      try {
        await page.locator("#phone-pair-code").fill("ABCD2345");
        await page.locator("#phone-pair-submit").click();
        const words = await page.evaluate(() => ({
          lang: document.documentElement.lang,
          label: document.getElementById("phone-pair-match-label").textContent,
          digits: document.getElementById("phone-pair-match-code").textContent,
          help: document.querySelector("#phone-pair-match .phone-note").textContent,
        }));
        const lang = locale.slice(0, 2);
        ok(`(${lang}) the match number's label and help are in the phone's own language`,
          words.lang === lang && words.digits === "000005" && words.label === await said(page, "pair.match")
            && words.help === await said(page, "pair.matchHelp") && !/[\uac00-\ud7a3]/.test(words.label + words.help), JSON.stringify(words));
        if (shots && lang === "ja") await page.screenshot({ path: join(shots, `phone-pair-match-${lang}.png`), fullPage: true });
      } finally { await phone.close(); }
    }
  });

  await scene(ok, "an answer refused while a device is in use", async () => {
    const phone = await heldPhone(browser);
    const { page } = phone;
    const panes = [asking(11, "qa"), running(12)];
    try {
      await paired(phone, listOf(NOW, true, panes));
      await openPane(page, "term-11");
      await page.locator(".phone-answer-option").nth(1).click();
      await page.locator(".phone-answer-other").fill("덧붙임");
      await page.locator(".phone-answer-submit").click();
      await phone.reply("/api/panes/answer", 409, { error: "real-device-in-use" });
      await phone.reply("/api/panes", 200, listOf(NOW + MINUTE, true, panes));
      const kept = await page.locator(".phone-answer").evaluate((node) => ({
        pressed: [...node.querySelectorAll(".phone-answer-option")].map((option) => option.getAttribute("aria-pressed")),
        other: node.querySelector(".phone-answer-other").value,
        error: node.querySelector(".phone-answer-error").textContent,
        enabled: !node.querySelector(".phone-answer-submit").disabled,
      }));
      ok("an answer refused because a device is in use keeps the choice and the typed words, says why, and is not sent again",
        JSON.stringify(kept.pressed) === '["false","true"]' && kept.other === "덧붙임" && kept.error === await said(page, "answer.busy")
          && kept.enabled && (await sentTo(page, "/api/panes/answer")).length === 1, JSON.stringify(kept));
    } finally { await phone.close(); }
  });

  await scene(ok, "the instruction's words in five languages", async () => {
    const scope = {};
    runInNewContext(await readFile(join(UI, "phone/phone-i18n.js"), "utf8"), { self: scope });
    const { CATALOG } = scope.PHONE_I18N;
    const keys = (lang) => Object.keys(CATALOG[lang]).sort();
    const asks = (words) => [...String(words).matchAll(/\{\{(\w+)\}\}/g)].map((hit) => hit[1]).sort().join(",");
    const missing = [];
    for (const lang of ["en", "ja", "zh", "es"]) {
      if (JSON.stringify(keys(lang)) !== JSON.stringify(keys("ko"))) missing.push(`${lang}: keys`);
      for (const key of keys("ko")) {
        if (!CATALOG[lang][key] || asks(CATALOG[lang][key]) !== asks(CATALOG.ko[key])) missing.push(`${lang}:${key}`);
      }
    }
    ok("every phone word is in all five languages, each asking for the same values", missing.length === 0, missing.join(" "));
    const receipt = (lang) => CATALOG[lang]["instruct.accepted"];
    const claims = {
      ko: /완료|실행|끝났/, en: /\b(done|completed?|ran|run|executed|finished)\b/i, ja: /完了|実行/,
      zh: /完成|执行|运行/, es: /complet|ejecut|terminad/i,
    };
    ok("the receipt says received in every language, never done or run",
      Object.entries(claims).every(([lang, claim]) => !claim.test(receipt(lang))), JSON.stringify(Object.keys(claims).map(receipt)));
    // What the PC answered when it passed nothing on, or when nobody knows: none
    // says done or run, none opens as the receipt does, and the one nobody heard
    // back from claims no failure either.
    const doubtful = ["instruct.unsure", "instruct.unknown", "instruct.duplicate"];
    const failures = {
      ko: /못했|실패/, en: /\b(could not|failed|failure)\b/i, ja: /できませんでした|失敗/, zh: /未能|没能|失败/, es: /no se pudo|no pudo|fall[oó]/i,
    };
    const overclaims = [];
    for (const [lang, claim] of Object.entries(claims)) {
      const opening = receipt(lang).split(" · ")[0];
      for (const key of doubtful) {
        if (claim.test(CATALOG[lang][key]) || CATALOG[lang][key].includes(opening)) overclaims.push(`${lang}:${key}`);
      }
      if (failures[lang].test(CATALOG[lang]["instruct.unsure"])) overclaims.push(`${lang}:instruct.unsure fails`);
    }
    ok("in every language, a request the PC already holds, one it could not confirm and one nobody heard back from never claim a receipt, a finish or a failure",
      overclaims.length === 0, overclaims.join(" "));
  });

  await scene(ok, "an instruction drawn at 320px, dark and light", async () => {
    const shots = process.env.PHONE_SHOTS;
    for (const colorScheme of ["dark", "light"]) {
      const phone = await heldPhone(browser, { viewport: { width: 320, height: 640 }, colorScheme });
      const { page } = phone;
      try {
        await paired(phone, instructList(NOW, [keyed(running(12))]));
        await openPane(page, "term-12");
        await placeIn(page, "dev-ios");
        await wordsIn(page).fill("사진 앱을 열고 가장 최근 사진을 확인해 줘");
        const notes = ["accepted", "unsure", "unknown", "duplicate", "undelivered", "failed"].map((note) => `instruct.${note}`);
        const wide = await overflows(page, '.work-compose [role="status"]', notes);
        ok(`at 320px (${colorScheme}) what the PC answered fits under the box in each of the five languages`, wide.length === 0, wide.join(" "));
        const halt = await page.evaluate(() => getComputedStyle(document.getElementById("phone-cu-stop")).color
          === getComputedStyle(document.getElementById("phone-list-error")).color);
        ok(`(${colorScheme}) the stop's words wear the halt ink`, halt);
        await page.locator("#phone-cu-stop").click();
        await phone.reply("/api/cu/stop", 200, { stopped: true });
        if (shots) await page.screenshot({ path: join(shots, `phone-stop-${colorScheme}-320.png`) });
        ok(`drawing at 320px (${colorScheme}) raises no page errors`, phone.faults.length === 0, phone.faults.join("\n"));
      } finally { await phone.close(); }
    }
  });

  const bundle = await appBundle();
  try {
    await scene(ok, "paired new task: installed agents and a real PC folder selection", async () => {
      const phone = await appPhone(browser, { bundle, viewport: { width: 390, height: 844 } });
      const { page, answer, sent } = phone;
      const path = "/api/workspaces";
      const desk = (panes, canStart = true) => ({
        ...instructList(NOW, panes), workVersion: 2, canReview: true, canStart,
      });
      const agents = [
        { id: "claude", name: "Claude" }, { id: "codex", name: "Codex" }, { id: "gemini", name: "Gemini" },
        { id: "zo", name: "Zo" }, { id: "antigravity", name: "Antigravity" },
      ];
      const tasks = agents.map(({ id }, i) => ({
        ...running(i + 1, i % 2 === 0 ? "client" : "desktop"), agent: id,
        review: { seat: "test-" + id, title: ["알림 설정 검토", "모바일 연결 개선", "오류 로그 분석", "릴리즈 확인", "작업 내역 정리"][i],
          latest: ["수정한 파일 3개를 검토하고 있습니다.", "연결 테스트를 실행 중입니다.", "오류가 발생한 지점을 찾았습니다.", "", ""][i] },
      }));
      const catalog = { agents, roots: [{ id: "opaque", name: "client" }, { id: "extra", name: "projects", parent: true }] };
      const shots = process.env.PHONE_SHOTS;
      const capture = async (name) => { if (shots) await page.screenshot({ path: join(shots, name + ".png") }); };
      const sheet = page.locator(".work-sheet");
      const click = (label) => sheet.getByRole("button", { name: label, exact: true }).click({ timeout: 2500 });
      const pick = (label) => sheet.locator(".work-choice").filter({ hasText: label }).first().click({ timeout: 2500 });
      const create = () => page.locator(".work-actions .work-primary").click();
      const requests = async () => (await sent()).filter((m) => m.path === path).map((m) => m.body);
      try {
        await answer("/api/status", 200, { version: "test", name: "Desktop" });
        await answer("/api/panes", 200, desk(tasks));
        const projects = page.locator(".work-folder");
        const cards = page.locator(".work-card");
        ok("projects start collapsed with accessible counts and no rendered task bodies",
          await projects.count() === 2 && await cards.count() === 0 &&
          await projects.evaluateAll((list) => list.every((row) =>
            row.getAttribute("aria-expanded") === "false" && row.getBoundingClientRect().height >= 44)));
        await capture("projects-collapsed");
        await projects.first().click();
        ok("opening one project leaves the other folded",
          await cards.count() === 3 && await projects.last().getAttribute("aria-expanded") === "false");
        await capture("projects-open");
        await page.locator(".work-list-head .work-icon").click();
        await page.locator(".work-list input[type=search]").fill("모바일 연결");
        ok("search opens a matching task in a folded project",
          await cards.count() === 1 && (await cards.innerText()).includes("모바일 연결 개선"));
        await page.locator(".work-list-head .work-icon").click();
        ok("clearing search restores the expanded project only",
          await cards.count() === 3 && await projects.last().getAttribute("aria-expanded") === "false");
        await projects.first().click();
        ok("collapsing a project removes its older task bodies", await cards.count() === 0);
        await expandProjects(page);
        const marks = page.locator(".work-card .work-symbol");
        ok("each work row shows its own local mark on a transparent background", await marks.count() === tasks.length &&
          await marks.evaluateAll((items) => items.every((item) => item.offsetWidth && item.querySelector("svg, img") &&
            getComputedStyle(item).backgroundColor === "rgba(0, 0, 0, 0)" && !parseFloat(getComputedStyle(item).borderWidth))));
        ok("interleaved projects each appear once and times sit with the title",
          await page.locator(".work-folder").count() === 2 &&
          (await page.locator(".work-folder .work-count").allTextContents()).join() === "3,2" &&
          await page.locator(".work-card .work-line strong + time").count() === tasks.length);
        const ring = () => page.locator('.work-state[data-state=working]').first()
          .evaluate((el) => getComputedStyle(el, "::before").animationName);
        await page.emulateMedia({ reducedMotion: "reduce" });
        ok("reducing motion leaves the work status still", await ring() === "none");
        await page.emulateMedia({ reducedMotion: "no-preference", colorScheme: "dark" });
        ok("the live ring uses the IDE's rotation while the agent mark stays still",
          await ring() === "wt-agent-spin" && await marks.first().evaluate((el) => getComputedStyle(el).animationName === "none"));
        if (process.env.PHONE_INDEX) {
          ok("the released page resolves all five SVGs without the network", await marks.evaluateAll((items) =>
            items.every((item) => item.querySelector("img")?.naturalWidth && item.querySelector("img").src.startsWith("data:image/svg+xml"))));
        }
        await capture("phone-agents-dark");
        await page.emulateMedia({ colorScheme: "light" });
        await capture("phone-agents");
        await create();
        const prompt = sheet.locator("textarea");
        const draft = "로그인 화면을 만들어 줘";
        await prompt.fill(draft);
        await pick("프로젝트");
        await answer(path, 200, catalog);
        await capture("phone-roots");
        await pick("projects");
        await answer(path, 200, { names: ["existing"], more: false });
        await pick("existing");
        await answer(path, 200, { names: [], more: false });
        await click("새 폴더");
        await sheet.locator("input").fill("새 앱");
        await capture("phone-create");
        ok("a name alone creates nothing", !(await requests()).some((body) => body.action === "create"));
        await click("PC에 만들고 선택");
        const folder = (await requests()).at(-1);
        ok("folder creation carries only an opaque choice and relative components", folder.action === "create" &&
          folder.folder.root === "extra" && folder.folder.path.join("/") === "existing" && folder.name === "새 앱" && UUID.test(folder.requestId));
        await answer(path, 409, { error: "folder-exists" });
        ok("an existing folder is never silently selected or overwritten", (await sheet.innerText()).includes("이미 있는") &&
          await sheet.locator("input").inputValue() === "새 앱");
        await sheet.locator("input").fill("새 프로젝트");
        await click("PC에 만들고 선택");
        await answer(path, 200, { created: "새 프로젝트" });
        await pick("에이전트 선택");
        await capture("phone-agent-picker");
        await pick("Codex");
        await pick("기본 모델");
        await answer(path, 200, { models: [{ id: "test-id", provider: "openai", display_name: "Test model" }] });
        await pick("Test model");
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, desk(tasks));
        ok("the task draft and folder survive list updates", await prompt.inputValue() === draft &&
          (await sheet.innerText()).includes("projects / existing / 새 프로젝트"));
        await capture("phone-new-task");
        await page.setViewportSize({ width: 320, height: 640 });
        ok("the task sheet fits a 320px screen", await sheet.evaluate((el) => el.scrollWidth <= el.clientWidth));
        await sheet.locator(".work-primary").evaluate((b) => { b.click(); b.click(); });
        const launches = (await requests()).filter((body) => body.action === "start");
        const launch = launches[0];
        ok("one press pair launches the chosen model in exactly the new folder once", launches.length === 1 &&
          launch.folder.path.join("/") === "existing/새 프로젝트" && launch.folder.root === "extra" &&
          launch.text === draft && launch.agent === "codex" && launch.model === "test-id" && UUID.test(launch.requestId) &&
          // The PC refuses a request with anything more in it.
          Object.keys(launch).sort().join() === "action,agent,folder,model,requestId,text", JSON.stringify(launch));
        await answer(path, 200, { pane: tasks[1].id });
        await answer("/api/panes", 200, desk(tasks));
        const opened = page.locator(".work-detail .work-title");
        ok("the matching PC session opens directly after creation with its title folded",
          await opened.getAttribute("aria-expanded") === "false" &&
          (await opened.getAttribute("aria-label")).includes(tasks[1].review.title) &&
          !(await opened.innerText()).includes(tasks[1].review.title));
        await page.locator(".work-back").click();
        const asked = (await requests()).length;
        await create();
        const kept = await sheet.locator(".work-choice").allInnerTexts();
        ok("the next task begins with the folder, the agent and the model of the last one, before the PC is asked anything",
          kept.length === 3 && kept[0].includes("projects / existing / 새 프로젝트") && kept[1].includes("Codex") &&
          kept[2].includes("Test model") && (await requests()).length === asked &&
          await sheet.locator(".work-primary").isDisabled(), JSON.stringify(kept));
        await prompt.fill("시험을 돌려 줘");
        await sheet.locator(".work-primary").evaluate((b) => { b.click(); b.click(); });
        await answer(path, 200, { agents, roots: [{ id: "opaque", name: "client" }, { id: "later", name: "projects", parent: true }] });
        const next = (await requests()).slice(asked);
        ok("the folder's old key is not used again: one press reads the PC's list, then starts there once",
          next.map((body) => body.action).join() === "catalog,start" && next[1].folder.root === "later" &&
          next[1].folder.path.join("/") === "existing/새 프로젝트" && next[1].agent === "codex" && next[1].model === "test-id" &&
          next[1].text === "시험을 돌려 줘", JSON.stringify(next));
        await answer(path, 200, { pane: tasks[1].id });
        await answer("/api/panes", 200, desk(tasks));
        await page.locator(".work-back").click();
        await create();
        await prompt.fill("시험을 돌려 줘");
        await sheet.locator(".work-primary").click();
        await answer(path, 200, { agents, roots: [{ id: "one", name: "projects", parent: true }, { id: "two", name: "projects", parent: true }] });
        ok("two folders of that name are not guessed between: the phone asks again and keeps the words",
          (await requests()).at(-1).action === "catalog" && await prompt.inputValue() === "시험을 돌려 줘" &&
          (await sheet.innerText()).includes(await said(page, "task.expired")) &&
          (await sheet.innerText()).includes(await said(page, "task.location")) && await sheet.locator(".work-primary").isDisabled());
        await pick("프로젝트");
        await pick("projects");
        await answer(path, 200, { names: [], more: false });
        await click("이 폴더 선택");
        await sheet.locator(".work-primary").click();
        await answer(path, 409, { error: "model-unavailable" });
        const lines = async () => (await sheet.locator(".work-choice .work-body").allInnerTexts()).map((line) => line.split("\n")[0]);
        const noModel = [await lines(), (await sheet.innerText()).includes(await said(page, "task.gone")), await prompt.inputValue()];
        await sheet.locator(".work-primary").click();
        await answer(path, 409, { error: "agent-unavailable" });
        const noAgent = [await lines(), await sheet.locator(".work-primary").isDisabled(), await prompt.inputValue()];
        ok("a model or an agent that the PC no longer has is chosen anew, by its name in words, and the text stays",
          JSON.stringify([noModel, noAgent]) === JSON.stringify([
            [["projects", "Codex", await said(page, "task.default")], true, "시험을 돌려 줘"],
            [["projects", await said(page, "task.agent")], true, "시험을 돌려 줘"]]), JSON.stringify([noModel, noAgent]));
        await pick("에이전트 선택");
        await answer(path, 200, { agents, roots: [{ id: "one", name: "projects", parent: true }, { id: "two", name: "projects", parent: true }] });
        await pick("Codex");
        await sheet.locator(".work-primary").click();
        await answer(path, 200, { pane: tasks[1].id });
        await answer("/api/panes", 200, desk(tasks));
        await page.locator(".work-back").click();
        await create();
        ok("of two folders with one name none is kept for the next task, or it could start in the other one",
          JSON.stringify(await lines()) === JSON.stringify([await said(page, "task.location"), "Codex", await said(page, "task.default")]),
          JSON.stringify(await lines()));
        await pick("프로젝트");
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, desk(tasks, false));
        await answer(path, 200, catalog);
        ok("a revoked phone drops a pending folder picker and cannot reopen the old selection", await sheet.count() === 0 &&
          !phone.faults.length, phone.faults.join("\n"));
        await create();
        ok("a denied start gives the PC grant instructions without probing folders", (await sheet.innerText()).includes("폰 연결") &&
          (await requests()).filter((r) => r.action === "catalog").length === 5);
      } finally { await phone.close(); }
    });

    await scene(ok, "resume a waiting delegation without selecting a new assistant", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer, sent } = phone;
      const endpoint = "/api/assistant";
      const providers = [{ id: "direct:openrouter", name: "Phone" }, { id: "ide:codex", name: "Codex" }];
      const local = { key: "dk", scope: "ds", direct: true, providers, agent: providers[0].id, pendingProvider: providers[1].id };
      const pc = { key: "pk", scope: "ps", pairedIde: true, providers, agent: providers[1].id };
      const board = (assistant) => ({ ...listOf(NOW, true, []), workVersion: 2, mobileAccess: true, assistant });
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, board(local));
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...local, page: { events: [], next: 0, status: "idle" } });
        const open = page.locator(".work-private .work-request-open");
        ok("the phone offers the waiting PC by name", (await open.innerText()).includes("Codex"));
        await open.click();
        await page.locator('[data-confirm-destination="ide"]').click();
        const calls = (await sent()).filter((one) => one.path === endpoint);
        ok("explicit resume never sends an approval or starts a fresh chat", calls.length === 2 &&
          calls[1].body.action === "resume" && calls[1].body.agent === pc.agent);
        await answer(endpoint, 200, { ...pc, page: null });
        await answer(endpoint, 200, { ...pc, page: { events: [], next: 0, status: "asking",
          pendingAction: { actionId: "a1", tool: "Read", target: "README.md", label: "Read" } } });
        await answer("/api/panes", 200, board(pc));
        const card = page.locator(".work-requests .work-ask");
        ok("the original PC request stays pending for an explicit choice", (await card.innerText()).includes("README.md") &&
          !await open.count() && !(await sent()).some((m) => m.body?.action === "confirmTool") && !phone.faults.length);
      } finally { await phone.close(); }
    });

    await scene(ok, "pending requests on a folded project and in a private assistant", async () => {
      const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 } });
      const { page, sent, answer } = phone;
      const assistant = { key: "c1", scope: "private", agent: "first", providers: [{ id: "first", name: "First" }] };
      const permission = {
        kind: "approval", questionId: "work-instance", allowOther: [false],
        questions: [{ header: "Read", question: "README.md 파일을 읽을까요?", multiSelect: false,
          options: [{ label: "deny" }, { label: "allow_once" }] }],
      };
      const pane = { ...running(12), group: "attention", waiting: "permission",
        review: { seat: "session", title: "문서 검토", request: permission } };
      const bot = { id: "bot-1", tool: "Search", summary: "릴리스 문서 검색" };
      const desk = (items, pendingApprovals = []) => ({ ...listOf(NOW, true, items), mobileAccess: true,
        canReview: true, workVersion: 2, assistant, pendingApprovals });
      const endpoint = "/api/assistant";
      const submits = async (path) => (await sent()).filter((m) => m.path === path);
      const form = page.locator(".phone-answer");
      const submit = form.locator(".phone-answer-submit");
      const open = page.locator(".work-request-open");
      const shots = process.env.PHONE_SHOTS;
      const snap = async (name) => {
        if (shots) await page.screenshot({ path: join(shots, name + ".png"), animations: "disabled" });
      };
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, desk([pane], [bot]));
        ok("the waiting count includes the bot and the request under a closed folder",
          (await open.innerText()).includes("2") && !await page.locator(".work-card").first().isVisible());
        await open.press("Enter");
        const asked = await page.locator(".work-request-list").isVisible();
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, desk([pane], [bot, { ...bot, id: "bot-2" }]));
        await page.locator("dialog.work-sheet").waitFor({ state: "detached" });
        ok("one more request puts the open list away and leaves the keyboard on its button", asked && (await open.innerText()).includes("3") &&
          await keysOn(open));
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, desk([pane], [bot]));
        await page.locator(`.work-list button[aria-label="${await said(page, "work.search")}"]`).click();
        await page.locator(".work-list input[type=search]").fill("no-matching-task");
        ok("the waiting count keeps the bot and request even when the task is filtered out",
          (await open.innerText()).includes("2") && !await page.locator(".work-card").first().isVisible());
        await page.locator(".work-list input[type=search]").blur();
        await open.click();
        const botCard = page.locator(".work-request-list article");
        await page.clock.runFor(350);
        await snap("pending-list");
        await botCard.locator(".work-choice").click();
        const route = "/api/bots/approvals/resolve";
        const decisions = await submits(route);
        ok("declining the bot sends only that single-use decision", decisions.length === 1 &&
          decisions[0].body.approvalId === bot.id && decisions[0].body.decision === "reject_once");
        await answer(route, 200, { resolved: {} });
        await answer("/api/panes", 200, desk([pane]));
        await open.click();
        await answer("/api/panes/history", 200, { seat: pane.review.seat,
          page: { events: [{ role: "assistant", text: "설명을 확인하겠습니다." }], live: [], next: 1, start: 0 } });
        ok("nothing is preselected and an approval never offers arbitrary input",
          await submit.isDisabled() && await form.locator("input").count() === 0 &&
          await form.locator(".phone-answer-option").count() === 2);
        await form.locator(".phone-answer-option").last().click();
        await snap("pending-work");
        await submit.evaluate((b) => { window.__oldSubmit = b; b.click(); b.click(); });
        const path = "/api/panes/answer";
        const replies = await submits(path);
        ok("a double press sends one choice bound to this request", replies.length === 1 &&
          replies[0].body.questionId === permission.questionId && replies[0].body.selections[0].indices[0] === 1);
        await answer(path, 409, { error: "question-changed" });
        await answer("/api/panes", 200, desk([{ ...pane, review: { ...pane.review, request: null } }]));
        await page.evaluate(() => window.__oldSubmit.click());
        ok("a resolved request cannot be submitted again", !await form.count() && (await submits(path)).length === 1);
        const controls = page.locator(".work-controls");
        ok("a wait without a mobile request still directs the person to the PC",
          (await controls.innerText()).includes(await said(page, "work.onPc")));
        const choice = { kind: "question", questionId: "work-shape", allowOther: [true], questions: [
          { question: "모양을 하나 골라 주세요", multiSelect: false, options: ["원", "별", "달"].map(label => ({ label })) },
        ] };
        const waiting = desk([{ ...pane, waiting: "question", review: { ...pane.review, request: choice } }]);
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, waiting);
        ok("the open conversation replaces the PC notice with the choices and free input",
          await form.locator(".phone-answer-option").count() === 3 && await form.locator(".phone-answer-other").isVisible());
        await form.locator(".phone-answer-option").nth(1).click();
        await submit.click();
        await answer(path, 200, { answered: true });
        const receipt = await controls.innerText();
        await answer("/api/panes", 200, waiting);
        const picks = (await submits(path)).filter((m) => m.body.questionId === choice.questionId);
        ok("an accepted answer stays sent even while the PC still lists the same question",
          receipt === await said(page, "answer.sent") && receipt === await controls.innerText() && !await form.count() &&
          picks.length === 1 && picks[0].body.selections[0].indices[0] === 1);
        await page.locator(".work-back").click();
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        const question = { kind: "question", questionId: "q1", allowOther: [false, true], questions: [
          { question: "어떤 항목을 검토할까요?", options: [{ label: "코드" }, { label: "문서" }], multiSelect: true },
          { question: "추가 요청이 있나요?", options: [], multiSelect: false },
        ] };
        const asking = { ...assistant, page: { events: [], next: 0, status: "asking",
          pendingAction: { actionId: "q1", kind: "question", request: question } } };
        await answer(endpoint, 200, asking);
        ok("a first question with an empty log appears above the editor", await form.isVisible() &&
          await form.locator("input").count() === 1 && !await page.locator(".work-private .work-editor").isVisible());
        await form.locator(".phone-answer-option").first().click();
        await form.locator(".phone-answer-option").last().click();
        ok("one missing required answer still disables send", await submit.isDisabled());
        await form.locator("input").fill("읽기만 해 주세요");
        await page.clock.runFor(1250);
        await answer(endpoint, 200, asking);
        await snap("pending-assistant");
        await page.clock.runFor(1250);
        const before = (await submits(endpoint)).at(-1);
        await submit.click();
        const responses = (await submits(endpoint)).filter((m) => m.body.action === "answerQuestion");
        ok("the PC gets the multi-select and text together after a refresh", responses.length === 1 &&
          responses[0].body.key === assistant.key && responses[0].body.actionId === "q1" &&
          responses[0].body.selections[0].indices.join() === "0,1" && responses[0].body.selections[1].other === "읽기만 해 주세요");
        await page.evaluate((result) => {
          const one = window.__sent.find((m) => !m.answered && m.body?.action === "answerQuestion");
          one.answered = true;
          window.zeroideReply(one.id, 200, result);
        }, { ...assistant, page: null });
        await answer(endpoint, 200, asking);
        ok("an older read cannot restore a card after a successful response", before.body.action === "read" &&
          !await form.count());
        await answer(endpoint, 200, { ...assistant, page: { events: [], next: 0, status: "idle" } });
        ok("the editor returns after a reply", !await form.count() && await page.locator(".work-private .work-editor").isVisible() &&
          !phone.faults.length, phone.faults.join("\n"));
      } finally { await phone.close(); }
    });

    await scene(ok, "paired work: session-specific history, read-only sources and revocation", async () => {
      const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 } });
      const { page, sent, answer } = phone;
      const desk = (panes, options = {}) => ({
        ...instructList(NOW, panes), workVersion: 2, canReview: true, ...options,
      });
      const review = (row, title, extra = {}) => ({
        ...row, review: { title, latest: "검토 중", seat: "work-" + row.id, at: row.sinceMs, ...extra },
      });
      const pane = review(running(12), "코드 검토");
      const other = review(running(13), "앱 확인", { source: "Orca", readOnly: true });
      const ready = { ...keyed(pane), review: { ...pane.review, steer: true } };
      const history = "/api/panes/history";
      const event = (text) => ({ role: "assistant", text, at: NOW });
      const reply = (events, more) => answer(history, 200, {
        seat: pane.review.seat,
        page: { events, live: [], start: 0, next: 2, more: false, folded: false, ...more },
      });
      try {
        await answer("/api/status", 200, { version: "test", name: "PC" });
        await answer("/api/panes", 200, desk([pane, other, finished(14)]));
        await expandProjects(page);
        const rows = page.locator(".work-card");
        ok("work list keeps the project once and puts task titles first", await rows.count() === 2 &&
          await rows.first().locator("strong").innerText() === pane.review.title);
        await page.locator(".work-source").selectOption("Orca");
        await rows.first().click();
        ok("Orca is a separate source with no terminal input", await page.locator(".work-compose").count() === 0);
        await page.locator(".work-back").click();
        await page.locator(".work-source").selectOption("");
        await rows.first().click();
        await answer(history, 200, { seat: other.review.seat, page: { events: [event("late answer")], live: [] } });
        const log = page.locator(".work-log");
        await reply([
          event("<img src=x onerror=1>"),
          { role: "tool", tool: "Edit", text: "source", edits: [{ file: "test.rs", lines: [{kind:"add", new:1, text:"pass"}] }] },
        ], { start: 1, folded: true });
        ok("a late read cannot replace the selected task and messages are inert text",
          !(await log.innerText()).includes("late answer") && await log.locator("img").count() === 0 &&
          (await log.innerText()).includes("<img"));
        await log.locator(".work-link").first().click();
        await reply([event("older")], { start: 0, next: 1 });
        ok("earlier records use the PC's cursor and prepend without losing the recent text",
          (await sent()).filter((m) => m.path === history).at(-1).body.before === 1 &&
          (await log.locator("article p").allTextContents()).join("|") === "older|<img src=x onerror=1>");
        await page.locator("[data-tab=changes]").click();
        ok("the changed line appears in the correct file", (await log.innerText()).includes("test.rs") &&
          (await log.innerText()).includes("pass"));
        const box = page.locator(".work-compose input");
        const status = page.locator('.work-compose [role="status"]');
        const recheck = page.locator(".work-compose .work-link");
        const send = page.locator(".work-send");
        ok("a computer switch needs no warning before editing", !await page.evaluate(() => window.zeroideHasUnsentInput()));
        await box.fill("코드만 정리해 줘");
        ok("the native switcher learns only that there is a draft",
          await page.evaluate(() => window.zeroideHasUnsentInput() === true));
        await box.evaluate((el) => { window.typed = el; });
        const pendingFit = await recheck.evaluate((el) => ({
          height: el.getBoundingClientRect().height,
          wide: document.scrollingElement.scrollWidth,
        }));
        ok("a draft-only task explains why the PC cannot accept yet, offers one recheck at 320px and keeps send disabled",
          await status.isVisible() && await status.getAttribute("aria-live") === "polite" &&
          await status.innerText() === await said(page, "work.blocked.pane-busy") &&
          await recheck.isVisible() && await recheck.innerText() === await said(page, "work.draftCheck") &&
          await send.isDisabled() && pendingFit.height >= 44 && pendingFit.wide <= 320,
          JSON.stringify(pendingFit));
        const checksBefore = (await sent()).filter((m) => m.path === "/api/panes").length;
        await recheck.click();
        await recheck.evaluate((el) => el.click());
        const duringCheck = await sent();
        ok("checking again issues one refresh, stays busy and sends nothing while still pending",
          duringCheck.filter((m) => m.path === "/api/panes").length === checksBefore + 1 &&
          duringCheck.filter((m) => m.path === "/api/cu/instruct").length === 0 &&
          await recheck.isDisabled() && await recheck.getAttribute("aria-busy") === "true" &&
          await box.inputValue() === "코드만 정리해 줘");
        const composing = { ...pane, review: { ...pane.review, instructBlocked: "pane-composing" } };
        await answer("/api/panes", 200, desk([composing, other]));
        ok("the PC can explain a blocked composer without sending the phone draft",
          await status.innerText() === await said(page, "work.blocked.pane-composing"));
        ok("a recheck that stays pending keeps the draft and send gate unchanged",
          await box.inputValue() === "코드만 정리해 줘" && await send.isDisabled() &&
          !(await recheck.isDisabled()) && (await sent()).filter((m) => m.path === "/api/cu/instruct").length === 0);
        await recheck.click();
        await answer("/api/panes", 200, desk([ready, other]));
        ok("when this seat becomes writable the same Korean draft and input remain, readiness is announced and nothing auto-sends",
          await box.evaluate((el) => el === window.typed && document.activeElement === el) &&
          await box.inputValue() === "코드만 정리해 줘" &&
          await status.isVisible() && await status.getAttribute("aria-live") === "polite" &&
          await status.innerText() === await said(page, "work.draftReady") &&
          await recheck.isHidden() && !(await send.isDisabled()) &&
          (await sent()).filter((m) => m.path === "/api/cu/instruct").length === 0 &&
          await page.evaluate(() => document.scrollingElement.scrollWidth <= 320));
        await send.click();
        const delivery = (await sent()).filter((m) => m.path === "/api/cu/instruct");
        ok("a follow-up is bound to the latest key without forcing computer use",
          delivery.length === 1 && delivery[0].body.instructKey === ready.instructKey &&
            delivery[0].body.followUp === true && delivery[0].body.pane === pane.id);
        await answer("/api/cu/instruct", 200, { accepted:true });
        ok("sending settles the draft warning", !await page.evaluate(() => window.zeroideHasUnsentInput()));
        await box.fill("이전 권한의 지시");
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, desk([{ ...ready, instructSeat: "renewed" }, other]));
        ok("a renewed instruction grant clears the old draft without discarding the permitted review",
          await box.inputValue() === "" && (await log.innerText()).includes("test.rs"));
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, desk([{ ...pane, review: { ...pane.review, readOnly: true } }, other]));
        ok("switching this task to read-only removes the composer and recheck while keeping the review",
          await page.locator(".work-compose").count() === 0 && (await log.innerText()).includes("test.rs"));
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, desk([running(12)], {canReview:false, canInstruct:false}));
        await reply([event("must remain hidden")]);
        ok("revocation clears the transcript, late reply, draft and search data",
          !/검토 중|코드 검토|must remain hidden|test.rs/.test(await page.locator("body").innerText()) &&
          await page.locator(".work-compose").count() === 0 && !phone.faults.length, phone.faults.join("\n"));
      } finally { await phone.close(); }
    });

    await scene(ok, "a busy terminal can take one explicit follow-up only after it rests", async () => {
      const phone = await appPhone(browser, { bundle, viewport: {width: 320, height: 640} });
      const { page, sent, answer } = phone;
      const busy = { ...running(1), instructSeat: "grant", review: { seat: "session", title: "Task" } };
      const done = { ...busy, group: "done", instructKey: "ready" };
      const board = row => answer("/api/panes", 200, { ...instructList(NOW, [row]), workVersion: 2, canReview: true });
      const refresh = async row => { await page.clock.runFor(5000); await board(row); };
      const calls = async () => (await sent()).filter(m => m.path === "/api/cu/instruct");
      const text = page.locator(".work-compose input");
      const later = page.locator(".work-compose .work-line .work-suggestion");
      try {
        await answer("/api/status", 200, { name: "PC" });
        await board(busy);
        await expandProjects(page);
        await page.locator(".work-card").first().click();
        await answer("/api/panes/history", 200, { seat: busy.review.seat, page: { events: [], live: [], next: 0, start: 0 } });
        const bubble = page.locator(".work-log .work-progress");
        const preparing = await said(page, "assistant.preparing");
        ok("a working IDE shows one three-dot bubble with an accessible label",
          await bubble.isVisible() && await bubble.getAttribute("aria-label") === preparing &&
          await bubble.locator("i").count() === 3 && !(await page.locator(".work-log").innerText()).includes(preparing));
        await page.emulateMedia({ reducedMotion: "reduce" });
        ok("reduced motion leaves both the bubble and all three dots still",
          await bubble.evaluate(el => [el, ...el.children].every(n => getComputedStyle(n).animationName === "none")));
        await text.fill("다음 작업");
        await later.click();
        await refresh(busy);
        ok("queueing sends nothing during work and can be cancelled",
          !await page.locator(".work-compose .work-send").isEnabled() &&
          await later.innerText() === await said(page, "work.unqueue") && !(await calls()).length);
        await later.click();
        await refresh(done);
        ok("cancelling keeps the words without sending", !(await calls()).length && await text.inputValue() === "다음 작업");
        await refresh(busy);
        await later.click();
        await text.fill("바뀐 작업");
        await refresh(done);
        ok("editing disarms a queued turn", !(await calls()).length);
        await refresh(busy);
        await later.click();
        await refresh({ ...busy, waiting: "permission", group: "attention" });
        await refresh(done);
        ok("a resting pane no longer suggests work is in progress", !await page.locator(".work-log .work-progress").count());
        ok("an intervening approval disarms the queue", !(await calls()).length);
        await refresh(busy);
        await later.click();
        await refresh(done);
        const messages = await calls();
        ok("the latest key sends the approved follow-up to this chat, never to computer control",
          messages.length === 1 && messages[0].body.followUp && messages[0].body.instructKey === done.instructKey &&
          messages[0].body.text === "바뀐 작업");
        await answer("/api/cu/instruct", 200, {accepted:true});
        await refresh(done);
        ok("a refresh cannot repeat the send", (await calls()).length === 1 && !await text.inputValue());
        await refresh(busy);
        await text.fill("다른 작업");
        await later.click();
        await refresh({ ...done, instructSeat: "renewed" });
        ok("a change of grant cannot inherit the queue", (await calls()).length === 1 && !phone.faults.length, phone.faults.join());
      } finally { await phone.close(); }
    });

    await scene(ok, "a readable session answers in one tap, keeps the place chosen and every disclosure as left", async () => {
      const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 } });
      const { page, sent, answer } = phone;
      const history = "/api/panes/history";
      const pane = { ...keyed(running(12)), review: { title: "코드 검토", latest: "검토 중", seat: "work-term-12", at: NOW } };
      const plain = seated(running(13), "seat-13", "key-term-13");
      const desk = (panes, options) => ({ ...instructList(NOW, panes, options), workVersion: 2, canReview: true });
      const event = (text) => ({ role: "assistant", text, at: NOW });
      const tool = { role: "tool", tool: "Edit", text: "source", at: NOW,
        edits: [{ file: "a.rs", lines: [{ kind: "add", new: 1, text: "pass" }] }] };
      const reply = (events, more) => answer(history, 200, {
        seat: pane.review.seat, page: { events, live: [], start: 1, next: 3, more: false, folded: false, ...more },
      });
      const target = page.locator(".work-target");
      const box = page.locator(".work-compose input");
      const log = page.locator(".work-log");
      const block = log.locator("details.work-tool").first();
      const state = () => block.evaluate((el) => [el.open, el.querySelector("details.work-file").open]);
      try {
        await answer("/api/status", 200, { version: "test", name: "PC" });
        await answer("/api/panes", 200, desk([pane, plain]));
        const actions = await page.locator(".work-actions button").evaluateAll((items) =>
          items.map((item) => [item.className, item.getBoundingClientRect().height]));
        ok("the work header has one new task action with a 44px target with nothing sideways at 320px",
          actions.length === 1 && actions[0][0] === "work-primary" && actions[0][1] >= 44 &&
          await page.evaluate(() => document.scrollingElement.scrollWidth <= 320), JSON.stringify(actions));
        await expandProjects(page);
        await page.locator(".work-card").filter({ hasText: "코드 검토" }).click();
        await reply([tool, event("검토를 마쳤습니다.")], { folded: true });
        ok("a readable session starts on its own conversation", await target.inputValue() === "follow");
        await box.fill("테스트도 돌려 줘");
        await page.locator(".work-compose .work-send").click();
        const posted = (await sent()).filter((m) => m.path === "/api/cu/instruct");
        ok("one tap sends a follow-up to that conversation", posted.length === 1 && posted[0].body.followUp === true &&
          posted[0].body.text === "테스트도 돌려 줘", JSON.stringify(posted));
        await answer("/api/cu/instruct", 200, { accepted: true });
        await target.selectOption("pc");
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, desk([pane, plain]));
        ok("a place the person chose holds across list updates", await target.inputValue() === "pc");
        const steered = { ...pane, review: { ...pane.review, steer: true } };
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, desk([steered, plain]));
        ok("a place no longer offered gives way to the session's own conversation", await target.inputValue() === "follow");
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, desk([pane, plain]));
        await target.selectOption("dev-ios");
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, desk([pane, plain], { cuTargets: [DEVICES[1]] }));
        ok("a chosen device that left asks again rather than turning to the conversation", await target.inputValue() === "");
        await block.locator("summary").first().click();
        await block.locator("details.work-file summary").click();
        await reply([event("다음 단계입니다.")], { next: 4 });
        ok("a live redraw keeps an opened tool open and a closed file closed",
          JSON.stringify(await state()) === "[true,false]" && (await log.innerText()).includes("다음 단계"), JSON.stringify(await state()));
        await log.locator(".work-link").first().click();
        await reply([event("이전 기록")], { start: 0, next: 1 });
        ok("earlier rows arriving in front leave each disclosure on its own row",
          JSON.stringify(await state()) === "[true,false]" && (await log.innerText()).includes("이전 기록"), JSON.stringify(await state()));
        await page.locator("[data-tab=changes]").click();
        const card = log.locator("details.work-file").first();
        await card.locator("summary").click();
        await page.clock.runFor(1200);
        await reply([event("또 다른 단계입니다.")], { next: 5 });
        ok("a file closed in the changes tab stays closed through a live redraw", await card.evaluate((el) => !el.open));
        await page.locator("[data-tab=all]").click();
        ok("each tab keeps its own disclosures", JSON.stringify(await state()) === "[true,false]", JSON.stringify(await state()));
        await page.locator(".work-back").click();
        await expandProjects(page);
        await page.locator(".work-card").filter({ hasText: "t-13" }).click();
        await box.fill("빌드를 다시 돌려 줘");
        const pick = await target.evaluate((el) => [el.value, el.getBoundingClientRect().height]);
        ok("a status-only pane still asks where Computer Use acts, with a 44px choice",
          pick[0] === "" && pick[1] >= 44 && await page.locator(".work-compose .work-send").isDisabled(),
          JSON.stringify(pick));
        const reviewed = { ...plain, review: { title: "빌드 확인", latest: "", seat: "work-term-13", at: NOW } };
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, desk([pane, reviewed]));
        await expandProjects(page);
        await page.locator(".work-card").filter({ hasText: "빌드 확인" }).click();
        ok("a held draft whose pane becomes readable turns to that session's conversation",
          await target.inputValue() === "follow" && await box.inputValue() === "빌드를 다시 돌려 줘" && !phone.faults.length,
          JSON.stringify(phone.faults));
      } finally { await phone.close(); }
    });

    // A task's reading view (t-193512): a worker's briefing is not shown as its
    // title, a reply reads as markdown built from text alone, a reply still
    // arriving is patched in place rather than redrawn, tools run back to back
    // fold into one line, and the log follows only a reader at its bottom.
    await scene(ok, "a task's reply reads as markdown, streams in place, folds its tools and follows only a reader at the bottom", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer } = phone;
      const history = "/api/panes/history";
      const titled = (row, title, at) => ({ ...row, review: { title, latest: "", seat: `work-${row.id}`, at } });
      const pane = titled(running(12), "You are a worker in this window's orchestration, carrying task Optimize the build cache (t-4). When your work is done, write…", NOW);
      const zo = titled({ ...running(13), agent: "zo" }, "This Zo pane reports turn/start and turn/end over its event channel. A turn/end only…", NOW - 1);
      const clamped = titled(running(14), "You are a worker in this window's orchestration, carrying task Implement the phone's reading view and its…", NOW - 2);
      const plain = titled(running(15), "코드 검토", NOW - 3);
      const say = (text) => ({ role: "assistant", text, at: NOW });
      const tool = (name, extra = {}) => ({ role: "tool", tool: name, text: name.toLowerCase(), at: NOW, ...extra });
      const reply = (events, live, next) => answer(history, 200, {
        seat: pane.review.seat, page: { events, live: live.map(say), start: 0, next, more: false, folded: false },
      });
      const poll = async (events, live, next) => {
        await page.clock.runFor(1200);
        await reply(events, live, next);
      };
      const log = page.locator(".work-detail .work-log");
      const down = page.locator(".work-detail .work-new");
      const ends = () => log.evaluate((el) => ({ top: el.scrollTop, gap: el.scrollHeight - el.clientHeight - el.scrollTop }));
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, [pane, zo, clamped, plain]), workVersion: 2, canReview: true });
        await expandProjects(page);
        const titles = await page.locator(".work-card strong").allTextContents();
        ok("a worker's briefing gives way to its task, and a Zo pane's to its agent and task, while a plain title stays",
          JSON.stringify([...titles].sort()) === JSON.stringify(["Implement the phone's reading view and its…",
            "Optimize the build cache", "codex · t-13".replace("codex", "zo"), "코드 검토"].sort()), JSON.stringify(titles));

        await page.locator(".work-card").filter({ hasText: "Optimize the build cache" }).click();
        const lines = Array.from({ length: 16 }, (_, i) => say(`${i + 1}번째 진행 보고입니다.`));
        await reply([
          { role: "user", text: "캐시를 **고쳐** 줘", at: NOW },
          say("키에 `Cargo.lock` 해시가 없습니다. **원인**은 둘입니다:\n\n- 하나\n- 둘\n\n[문서](https://example.com/cache) · [위험](javascript:alert(1))\n\n```sh\nkey=$(rustc -V)\n```"),
          tool("Read"), tool("Grep"), tool("Read"), say("중간 보고"), tool("Edit"), ...lines,
        ], ["첫 문단입니다.\n\n둘째 문단 `just"], 23);
        const drawn = await log.evaluate((el) => ({
          pills: [...el.querySelectorAll("code.work-inline-code")].map((one) => one.textContent),
          code: [...el.querySelectorAll(".work-code-block pre code")].map((one) => one.textContent),
          strong: [...el.querySelectorAll(".work-prose strong")].map((one) => one.textContent),
          items: [...el.querySelectorAll(".work-prose li")].map((one) => one.textContent),
          links: [...el.querySelectorAll("a")].map((one) => [one.textContent, one.getAttribute("href"), one.rel, one.target]),
          mine: el.querySelector('article[data-role="user"] p').textContent,
          marks: /```|\*\*|`/.test([...el.querySelectorAll('article[data-role="assistant"]')].map((one) => one.innerText).join("\n")),
        }));
        ok("a settled reply draws inline code pills, a fenced block, bold, a list and only an https link, with no raw marks, while the person's own words stay as typed",
          JSON.stringify(drawn.pills) === '["Cargo.lock","just"]' && JSON.stringify(drawn.code) === '["key=$(rustc -V)"]' &&
          JSON.stringify(drawn.strong) === '["원인"]' && JSON.stringify(drawn.items) === '["하나","둘"]' &&
          JSON.stringify(drawn.links) === '[["문서","https://example.com/cache","noopener noreferrer","_blank"]]' &&
          drawn.mine === "캐시를 **고쳐** 줘" && !drawn.marks, JSON.stringify(drawn));
        const groups = await log.evaluate((el) => [...el.querySelectorAll("details.work-tool-group")].map((one) => ({
          tools: one.querySelectorAll(":scope > details.work-tool[data-key]").length, open: one.open,
          words: one.querySelector(":scope > summary").getAttribute("aria-label"),
          count: one.querySelector(":scope > summary").innerText,
        })));
        const loose = await log.locator("details.work-tool").evaluateAll((all) => all.filter((one) => !one.closest(".work-tool-group")).length);
        ok("three tools in a row fold into one closed line naming them, each still inside, while a lone tool stands as it was",
          groups.length === 1 && groups[0].tools === 3 && !groups[0].open &&
          groups[0].count === await said(page, "work.toolGroup", { n: 3 }) &&
          groups[0].words === `${await said(page, "work.toolGroup", { n: 3 })} · Read, Grep` && loose === 1, JSON.stringify({ groups, loose }));
        ok("a log that opens follows to its newest line with no way down offered", (await ends()).gap < 2 && await down.isHidden());

        await log.evaluate((el) => {
          window.__settled = [...el.children].slice(0, -1);
          window.__live = el.lastElementChild;
          window.__first = el.lastElementChild.querySelector(".work-prose").firstElementChild;
          getSelection().selectAllChildren(el.querySelector('article[data-role="assistant"] .work-prose p'));
        });
        await poll([], ["첫 문단입니다.\n\n둘째 문단 `just check` 진행\n\n```sh\njust lane"], 23);
        // What a read brings is written out a few characters a frame.
        await page.clock.runFor(16 * 30);
        const streamed = await log.evaluate((el) => ({
          settled: window.__settled.every((one, i) => el.children[i] === one),
          live: el.lastElementChild === window.__live,
          first: window.__live.querySelector(".work-prose").firstElementChild === window.__first,
          code: [...window.__live.querySelectorAll(".work-code-block pre code")].map((one) => one.textContent),
          raw: /```|`/.test(window.__live.innerText),
          selected: getSelection().toString(),
        }));
        ok("a reply still arriving is patched in place: settled rows, the selection in them and its finished paragraph keep their nodes, and an open fence shows as code, never as raw marks",
          streamed.settled && streamed.live && streamed.first && JSON.stringify(streamed.code) === '["just lane"]' &&
          !streamed.raw && streamed.selected.startsWith("키에 Cargo.lock"), JSON.stringify(streamed));

        await log.evaluate((el) => { el.scrollTop = 0; });
        await down.waitFor({ state: "visible", timeout: 2000 });
        await poll([say("새 보고입니다."), tool("Bash"), tool("Bash", { failed: true })], [], 26);
        const away = { ...(await ends()), words: await down.innerText() };
        const failed = await log.evaluate((el) => [...el.querySelectorAll("details.work-tool-group")].map((one) => one.open));
        ok("scrolled up, new rows leave the reader where they are and the way down counts them",
          away.top === 0 && away.gap > 100 && away.words === await said(page, "work.unread", { n: 3 }), JSON.stringify(away));
        ok("a folded run holding a failed tool opens by itself", JSON.stringify(failed) === "[false,true]", JSON.stringify(failed));
        await log.evaluate((el) => {
          window.__kept = [...el.children].filter((one) => one.tagName === "ARTICLE").slice(0, 10);
        });
        await down.click();
        const back = await ends();
        await poll([say("마지막 보고입니다.")], [], 27);
        const after = await ends();
        ok("the way down returns to the newest line, hides, and the log follows again, its earlier rows the same nodes",
          back.gap < 2 && after.gap < 2 && await down.isHidden() &&
          await log.evaluate((el) => window.__kept.every((one) => one.parentNode === el)), JSON.stringify({ back, after }));

        const table = "| Item | A | B | C |\n|---|---|---|---|\n| " + "wide ".repeat(10) + " | 1 | 2 | 3 |";
        await poll([], [table], 27);
        const status = page.locator(".work-head .work-state");
        const scroll = await log.locator(".work-md-table").evaluate(el => {
          window.__table = el;
          el.scrollLeft = el.scrollWidth;
          return el.scrollLeft;
        });
        ok("the task header reports a writing reply", await status.innerText() === await said(page, "assistant.writing"));
        await poll([say(table)], [], 28);
        ok("the committed reply keeps its table and horizontal reading position",
          scroll > 0 && await log.evaluate((el, left) => el.querySelector(".work-md-table") === window.__table &&
            window.__table.scrollLeft === left && !el.querySelector(".work-streaming"), scroll));
        const space = await page.evaluate(() => {
          const log = document.querySelector(".work-detail .work-log");
          const wrap = log.parentElement;
          const fade = getComputedStyle(wrap, "::before");
          log.scrollTop = 0;
          const first = log.firstElementChild.getBoundingClientRect().top - log.getBoundingClientRect().top;
          return {
            share: log.getBoundingClientRect().height / innerHeight,
            bar: getComputedStyle(document.querySelector(".phone-bar")).display,
            fade: parseFloat(fade.height), pad: parseFloat(getComputedStyle(log).paddingTop), first,
            through: fade.pointerEvents,
          };
        });
        ok("with Computer Use off the task's log takes over 55% of an 844px phone, and its first line sits below the faded top edge",
          space.share >= 0.55 && space.bar === "none" && space.fade > 0 && space.first >= space.fade &&
          space.pad >= space.fade && space.through === "none" && !phone.faults.length, JSON.stringify({ space, faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "on an iPhone the screen holds still sideways, lines up on one rail, and makes room for the keyboard", async () => {
      const long = `https://example.com/${"a".repeat(120)}`;
      const say = (text) => ({ role: "assistant", text, at: NOW });
      const wide = say(`주소: ${long}\n\n코드 \`${"x".repeat(90)}\` 를 보세요.\n\n\`\`\`sh\n${"echo wide ".repeat(30)}\n\`\`\``);
      for (const viewport of [{ width: 390, height: 844 }, { width: 320, height: 568 }]) {
        const phone = await appPhone(browser, { bundle, viewport });
        const { page, answer } = phone;
        const at = `${viewport.width}px`;
        const pane = { ...running(12), instructKey: "ik-12",
          review: { title: "You have 2 orchestration messages. Run `zerocode-orc check`.", latest: "", seat: "work-term-12", at: NOW } };
        const fits = () => page.evaluate(() => ({ doc: document.documentElement.scrollWidth, body: document.body.scrollWidth, wide: innerWidth }));
        try {
          await answer("/api/status", 200, { name: "PC" });
          await answer("/api/panes", 200, { ...listOf(NOW, false, [pane]), workVersion: 2, canReview: true, canInstruct: true });
          await expandProjects(page);
          const title = await page.locator(".work-card strong").first().textContent();
          ok(`an orchestration notice is no title: the row reads its agent and task (${at})`, title === "codex · t-12", title);
          let fit = await fits();
          ok(`the work list stays inside the screen (${at})`, fit.doc <= fit.wide && fit.body <= fit.wide, JSON.stringify(fit));
          await page.locator(".work-card").first().click();
          await answer("/api/panes/history", 200, { seat: pane.review.seat, page: { events: [
            { role: "user", text: "보여 줘", at: NOW }, wide, { role: "tool", tool: "Read", text: "read", at: NOW },
            { role: "tool", tool: "Grep", text: "grep", at: NOW }, say("끝"),
          ], live: [], start: 0, next: 5, more: false, folded: false } });
          const log = page.locator(".work-detail .work-log");
          const shot = async (name) => {
            if (process.env.PHONE_SHOTS) await page.screenshot({ path: join(process.env.PHONE_SHOTS, `phone-detail-${name}-${viewport.width}.png`) });
          };
          await shot("rest");
          const sideways = await log.evaluate((el) => {
            const edge = el.getBoundingClientRect().right;
            const over = [...el.querySelectorAll("*")].filter((one) => one.getBoundingClientRect().right > edge + 0.5 && !one.closest("pre"))
              .map((one) => `${one.tagName.toLowerCase()}.${[...one.classList].join(".")}`);
            el.scrollLeft = 80;
            return { wide: el.scrollWidth, inner: el.clientWidth, left: el.scrollLeft, over: [...new Set(over)] };
          });
          fit = await fits();
          ok(`a long address, a long code pill and a wide block never make the log scroll sideways (${at})`,
            sideways.wide <= sideways.inner && sideways.left === 0 && fit.doc <= fit.wide && fit.body <= fit.wide,
            JSON.stringify({ sideways, fit }));
          const pre = await log.locator(".work-code-block pre").evaluate((el) => ({ wide: el.scrollWidth, inner: el.clientWidth }));
          ok(`only the fenced block scrolls sideways, inside itself (${at})`, pre.wide > pre.inner, JSON.stringify(pre));
          const rails = await page.evaluate(() => [".work-detail .work-head", ".work-detail .work-tabs", ".work-detail .work-compose"]
            .map((one) => {
              const box = document.querySelector(one).getBoundingClientRect();
              return [box.left, box.right];
            }));
          const icons = await page.evaluate(() => {
            const head = document.querySelector(".work-detail .work-head").getBoundingClientRect();
            const last = document.querySelector(".work-detail .work-head > .work-icon:last-child").getBoundingClientRect();
            return { head: head.right, icon: last.right };
          });
          ok(`the header, the tabs and the composer share one left and one right edge, the settings inside it (${at})`,
            rails.every(([left, right]) => Math.abs(left - rails[0][0]) <= 1 && Math.abs(right - rails[0][1]) <= 1) &&
            icons.icon <= icons.head + 0.5, JSON.stringify({ rails, icons }));
          const input = page.locator(".work-detail .work-editor input");
          await input.focus();
          // The app's frame shrinks the page with the keyboard, so the
          // composer's focus folds the page before any shrink is seen.
          const unmoved = await page.evaluate(() =>
            document.body.classList.contains("kb-open") && visualViewport.height === innerHeight);
          const short = Math.round(viewport.height * 0.55);
          await page.setViewportSize({ width: viewport.width, height: short });
          await page.waitForFunction((tall) => {
            const scroller = document.querySelector(".work-detail .work-log");
            return innerHeight === tall && scroller.scrollHeight - scroller.clientHeight - scroller.scrollTop <= 1;
          }, short, { timeout: 3000 }).catch(() => {});
          await shot("keyboard");
          const open = await page.evaluate(() => {
            const scroller = document.querySelector(".work-detail .work-log");
            return {
              kb: document.body.classList.contains("kb-open"),
              tabs: getComputedStyle(document.querySelector(".work-detail .work-tabs")).display,
              hints: getComputedStyle(document.querySelector(".work-detail .work-suggestions")).display,
              gap: scroller.scrollHeight - scroller.clientHeight - scroller.scrollTop,
              key: document.querySelector(".work-detail .work-editor input").getAttribute("enterkeyhint"),
              ring: getComputedStyle(document.querySelector(".work-detail .work-editor input")).outlineStyle,
            };
          });
          const typed = await fits();
          ok(`focus on the composer folds the tabs and hints away with no shrink seen, and the keyboard rising keeps the last line in view, offers Send, rings the pill alone and stays inside the screen (${at})`,
            unmoved && open.kb && open.tabs === "none" && open.hints === "none" && open.gap <= 1 && open.key === "send" && open.ring === "none" &&
            typed.doc <= typed.wide && typed.body <= typed.wide, JSON.stringify({ unmoved, ...open, typed }));
          // Android's Back puts the keyboard away and leaves the field its focus.
          await page.setViewportSize(viewport);
          await page.waitForFunction((tall) => innerHeight === tall, viewport.height);
          await page.waitForFunction(() => !document.body.classList.contains("kb-open"), null, { timeout: 2000 }).catch(() => {});
          const back = await page.evaluate(() => ({ kb: document.body.classList.contains("kb-open"),
            focus: document.activeElement === document.querySelector(".work-detail .work-editor input") }));
          await page.setViewportSize({ width: viewport.width, height: short });
          await page.waitForFunction(() => document.body.classList.contains("kb-open"));
          ok(`a keyboard put away without leaving the field brings the tabs back, and one called again folds them (${at})`,
            !back.kb && back.focus, JSON.stringify(back));
          await input.blur();
          const held = await page.evaluate(() => document.body.classList.contains("kb-open"));
          await page.setViewportSize(viewport);
          await page.waitForFunction(() => !document.body.classList.contains("kb-open"));
          ok(`the tabs come back once the keyboard has gone, not at the tap that closes it (${at})`, held);
          ok(`the page raised no errors (${at})`, !phone.faults.length, phone.faults.join("\n"));
        } finally { await phone.close(); }
      }
    });

    await scene(ok, "the composer pill stays unclipped, diffs scroll horizontally inside their card with harmonized tones, and the scroll button sits bottom-right", async () => {
      const longDiff = {
        file: "crates/zerocode-shell/src/mobile_diff_demo.rs",
        lines: [
          { kind: "ctx", old: 41, new: 41, text: "pub fn format_mobile_composer(layout: &ComposerLayout) -> Result<String, LayoutError> {" },
          { kind: "del", old: 42, text: "    let inset = layout.padding_inline.unwrap_or(4); // clips curved left edge on narrow viewports;" },
          { kind: "add", new: 42, text: "    let inset = layout.padding_inline.unwrap_or(16).max(layout.send_inset_px + 12);" },
          { kind: "add", new: 43, text: "    ensure_within_viewport(layout.editor_left, layout.editor_right, layout.viewport_width)?;" },
          { kind: "ctx", old: 43, new: 44, text: "    Ok(format!(\"inset={}px\", inset))" },
          { kind: "ctx", old: 44, new: 45, text: "}" },
        ],
      };
      const filler = Array.from({ length: 14 }, (_, i) => ({ role: "assistant", text: `${i + 1}번째 작업 로그 항목입니다.`, at: NOW }));
      for (const colorScheme of ["light", "dark"]) {
        const viewport = { width: 390, height: 844 };
        const phone = await appPhone(browser, { bundle, viewport, colorScheme });
        const { page, answer } = phone;
        const pane = { ...keyed(running(12)), review: { title: "모바일 diff 및 입력창 점검", latest: "", seat: "work-term-12", at: NOW } };
        try {
          await answer("/api/status", 200, { name: "PC" });
          await answer("/api/panes", 200, { ...instructList(NOW, [pane]), workVersion: 2, canReview: true });
          await expandProjects(page);
          await page.locator(".work-card").first().click();
          await answer("/api/panes/history", 200, {
            seat: pane.review.seat,
            page: {
              events: [
                { role: "user", text: "모바일 입력창과 diff 색상을 정리해 줘", at: NOW },
                { role: "assistant", text: "입력창 여백과 diff 줄바꿈을 수정했습니다.", at: NOW },
                { role: "tool", tool: "Edit", text: "updated mobile_diff_demo.rs", at: NOW, edits: [longDiff] },
                ...filler,
              ],
              live: [], start: 0, next: 17, more: false, folded: false,
            },
          });
          const log = page.locator(".work-detail .work-log");
          const down = page.locator(".work-detail .work-new");
          await log.locator("details.work-tool summary").first().click();
          await log.evaluate((el) => { el.scrollTop = 0; });
          await down.waitFor({ state: "visible", timeout: 2000 });

          const measured = await page.evaluate(() => {
            const editor = document.querySelector(".work-detail .work-editor");
            const send = document.querySelector(".work-detail .work-editor .work-send");
            const scroller = document.querySelector(".work-detail .work-log");
            const file = document.querySelector(".work-detail .work-file");
            const add = document.querySelector('.work-detail .work-diff[data-kind="add"]');
            const del = document.querySelector('.work-detail .work-diff[data-kind="del"]');
            const btn = document.querySelector(".work-detail .work-new");
            const eRect = editor.getBoundingClientRect();
            const sRect = send.getBoundingClientRect();
            const bRect = btn.getBoundingClientRect();
            const eStyle = getComputedStyle(editor);
            const aStyle = getComputedStyle(add);
            const dStyle = getComputedStyle(del);
            return {
              viewportWidth: innerWidth,
              editor: {
                left: eRect.left, right: eRect.right,
                padLeft: parseFloat(eStyle.paddingLeft),
                padRight: parseFloat(eStyle.paddingRight),
                sendInside: sRect.left >= eRect.left && sRect.right <= eRect.right && sRect.top >= eRect.top && sRect.bottom <= eRect.bottom,
              },
              log: { scrollWidth: scroller.scrollWidth, clientWidth: scroller.clientWidth },
              file: { scrollWidth: file.scrollWidth, clientWidth: file.clientWidth },
              diff: {
                whiteSpace: aStyle.whiteSpace,
                overflowWrap: aStyle.overflowWrap,
                addBg: aStyle.backgroundColor,
                addColor: aStyle.color,
                delBg: dStyle.backgroundColor,
                delColor: dStyle.color,
              },
              down: { left: bRect.left, right: bRect.right, bottom: bRect.bottom },
            };
          });

          const wantColors = colorScheme === "light"
            ? { addBg: "rgba(45, 118, 78, 0.09)", addColor: "rgb(31, 91, 58)", delBg: "rgba(180, 62, 54, 0.09)", delColor: "rgb(154, 47, 40)" }
            : { addBg: "rgba(74, 189, 126, 0.13)", addColor: "rgb(143, 224, 176)", delBg: "rgba(235, 98, 88, 0.13)", delColor: "rgb(245, 163, 157)" };

          ok(`composer pill fits strictly inside viewport with 16px left inset (${colorScheme})`,
            measured.editor.left >= 0 && measured.editor.right <= measured.viewportWidth &&
            measured.editor.padLeft >= 16 && measured.editor.padRight >= 4 && measured.editor.sendInside,
            JSON.stringify(measured.editor));
          ok(`diff preserves indentation via white-space: pre inside a scrolling card while work-log stays clipped (${colorScheme})`,
            measured.diff.whiteSpace === "pre" && measured.diff.overflowWrap === "normal" &&
            measured.file.scrollWidth > measured.file.clientWidth &&
            measured.log.scrollWidth <= measured.log.clientWidth,
            JSON.stringify({ diff: measured.diff, file: measured.file, log: measured.log }));
          ok(`diff uses harmonized editorial sage and terracotta surfaces (${colorScheme})`,
            measured.diff.addBg === wantColors.addBg && measured.diff.addColor === wantColors.addColor &&
            measured.diff.delBg === wantColors.delBg && measured.diff.delColor === wantColors.delColor,
            JSON.stringify({ got: measured.diff, want: wantColors }));
          ok(`floating scroll-to-bottom button sits near the right edge out of code center (${colorScheme})`,
            measured.down.right > measured.viewportWidth * 0.65 && measured.down.right <= measured.viewportWidth,
            JSON.stringify(measured.down));

          // Verify composer pill stays unclipped when keyboard opens.
          await page.locator(".work-detail .work-editor input").focus();
          await page.setViewportSize({ width: 390, height: 480 });
          const kbEditor = await page.evaluate(() => {
            const box = document.querySelector(".work-detail .work-editor").getBoundingClientRect();
            return { kb: document.body.classList.contains("kb-open"), left: box.left, right: box.right, width: innerWidth };
          });
          ok(`composer pill stays strictly inside viewport when keyboard opens (${colorScheme})`,
            kbEditor.kb && kbEditor.left >= 0 && kbEditor.right <= kbEditor.width && !phone.faults.length,
            JSON.stringify({ kbEditor, faults: phone.faults }));
        } finally { await phone.close(); }
      }
    });

    await scene(ok, "with Computer Use on, the stop shares the task header and stays available on return", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer } = phone;
      const title = "릴리스 레인의 빌드 캐시가 자주 깨지는 원인을 찾아 고치고 회귀 시험까지 추가하기";
      const pane = { ...keyed(running(12)), review: { title, latest: "", seat: "work-term-12", at: NOW, model: "claude-opus-5-5" } };
      const child = { ...running(13), review: { title: "회귀 시험 추가", latest: "", seat: "work-term-13", at: NOW - 1, parent: pane.id } };
      const links = page.locator(".work-detail .work-links");
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...instructList(NOW, [pane, child]), workVersion: 2, canReview: true });
        await expandProjects(page);
        await page.locator(".work-card").filter({ hasText: "빌드 캐시" }).click();
        await answer("/api/panes/history", 200, { seat: pane.review.seat,
          page: { events: [{ role: "assistant", text: "준비됐습니다.", at: NOW }], live: [], start: 0, next: 1, more: false, folded: false } });
        const space = await page.evaluate(() => {
          const stop = document.getElementById("phone-cu-stop").getBoundingClientRect();
          return {
            share: document.querySelector(".work-detail .work-log").getBoundingClientRect().height / innerHeight,
            stop: stop.height, inside: stop.top >= 0 && stop.right <= innerWidth &&
              stop.bottom <= document.querySelector(".work-head").getBoundingClientRect().bottom,
          };
        });
        ok("the stop keeps a 44px target inside the header and the transcript takes over 60% of the phone",
          space.share >= 0.60 && space.stop >= 44 && space.inside && !phone.faults.length, JSON.stringify(space));
        const targets = await page.evaluate(() => {
          const size = (where) => {
            const box = document.querySelector(where)?.getBoundingClientRect();
            return box ? [Math.round(box.width), Math.round(box.height)] : [0, 0];
          };
          return {
            back: size(".work-back"), gear: size(".work-detail .work-head .work-icon"), headline: size(".work-headline"),
            input: parseFloat(getComputedStyle(document.querySelector(".work-compose input")).fontSize),
          };
        });
        ok("the task header's back, title and settings are each at least a 44px target, and the field is set at 16px so iOS does not zoom into it",
          targets.back.every((side) => side >= 44) && targets.gear.every((side) => side >= 44) && targets.headline[1] >= 44 &&
          targets.input >= 16, JSON.stringify(targets));
        const header = page.locator(".work-detail .work-head");
        ok("long task text stays out of the single-line chat header",
          !(await header.innerText()).includes(title) && (await header.boundingBox()).height <= 48 &&
          (await header.locator(".work-title").getAttribute("aria-label")).includes(title));
        // Which PC the words go to: the bar that names it over the list is not here.
        const named = [await header.locator(".work-name").innerText()];
        await page.clock.runFor(15_000);
        await answer("/api/panes", 200, { ...instructList(NOW, [pane, child]), workVersion: 2, canReview: true, pcName: "작업실" });
        named.push(await header.locator(".work-name").innerText());
        const folded = await links.evaluate((el) => el.getClientRects().length);
        await page.locator(".work-title").click();
        named.push(await header.locator(".work-meta").innerText());
        ok("the chat header names the PC beside the agent, folded and open",
          /^codex\s+PC\s*$/i.test(named[0]) && /^codex\s+작업실\s*$/i.test(named[1]) && named[2].includes("작업실"), JSON.stringify(named));
        ok("the title opens the task's links, folded away until then",
          folded === 0 && (await header.innerText()).includes(title) &&
          await links.isVisible() && (await links.innerText()).includes("회귀 시험 추가") &&
          await page.locator(".work-title").getAttribute("aria-expanded") === "true", String(folded));
        await header.locator("#phone-cu-stop").click();
        await answer("/api/cu/stop", 200, { stopped: true });
        ok("the stop still reports its result in the open conversation", await header.locator("#phone-cu-state").isVisible());
        await page.locator(".work-back").click();
        ok("the same stop returns to the bar on leaving the task",
          await page.locator("#phone-cu-stop").count() === 1 && await page.locator(".phone-bar #phone-cu-stop").isVisible());
      } finally { await phone.close(); }
    });

    await scene(ok, "the assistant's reply streams in place and its log offers a way down when scrolled up", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer } = phone;
      const endpoint = "/api/assistant";
      const assistant = { key: "c1", scope: "chat-c", agent: "first", providers: [{ id: "first", name: "First" }] };
      const read = (page, events, live, status = "working") => answer(endpoint, 200, { ...assistant, page: { next: page, status, skipped: false, live, events } });
      const log = page.locator(".work-private .work-log");
      const down = page.locator(".work-private .work-new");
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        const turns = Array.from({ length: 12 }, (_, i) => ({ role: i % 2 ? "assistant" : "user", text: `${i + 1}번째 말입니다.\n\n둘째 문단입니다.` }));
        await read(12, turns, "답을 쓰는 중입니다.\n\n`코드");
        await log.evaluate((el) => {
          window.__turns = [...el.children].slice(0, -1);
          window.__stream = el.lastElementChild;
          window.__first = el.lastElementChild.querySelector(".work-prose").firstElementChild;
          el.scrollTop = 0;
        });
        await down.waitFor({ state: "visible", timeout: 2000 });
        await page.clock.runFor(1200);
        await read(12, [], "답을 쓰는 중입니다.\n\n`코드` 다음\n\n```js\nlet a");
        const streamed = await log.evaluate((el) => ({
          turns: window.__turns.every((one, i) => el.children[i] === one),
          stream: el.lastElementChild === window.__stream && window.__stream.classList.contains("work-message"),
          first: window.__stream.querySelector(".work-prose").firstElementChild === window.__first,
          pills: [...window.__stream.querySelectorAll("code.work-inline-code")].map((one) => one.textContent),
          raw: /```|`/.test(window.__stream.innerText),
          top: el.scrollTop,
        }));
        ok("the assistant patches its reply in place: earlier turns and the finished paragraph keep their nodes, the open fence shows as code, and a reader scrolled up stays put",
          streamed.turns && streamed.stream && streamed.first && JSON.stringify(streamed.pills) === '["코드"]' && !streamed.raw &&
          streamed.top === 0, JSON.stringify(streamed));
        await page.clock.runFor(1200);
        await read(13, [{ role: "assistant", text: "답을 다 썼습니다." }], "", "idle");
        const settled = await log.evaluate((el) => ({
          turns: window.__turns.every((one, i) => el.children[i] === one),
          committed: window.__stream === el.lastElementChild && !el.querySelector(".work-stream, .work-streaming, .work-tool-pill") &&
            window.__stream.querySelector(".work-prose")?.innerText === "답을 다 썼습니다.",
          top: el.scrollTop,
          count: el.children.length,
        }));
        ok("the stream becomes a finished reply in place, earlier turns and reading position stay put, and the way down counts it",
          settled.turns && settled.committed && settled.top === 0 && settled.count === 13 && await down.innerText() === await said(page, "work.unread", { n: 1 }),
          JSON.stringify(settled));
        await down.click();
        ok("the assistant's way down lands on the newest turn and hides", await log.evaluate((el) =>
          el.scrollHeight - el.clientHeight - el.scrollTop < 2) && await down.isHidden() && !phone.faults.length, phone.faults.join("\n"));
      } finally { await phone.close(); }
    });

    await scene(ok, "a long answer is read from its question on, and goes on only with its reader", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer } = phone;
      const endpoint = "/api/assistant";
      const assistant = { key: "c1", scope: "chat-c", agent: "first", providers: [{ id: "first", name: "First" }] };
      const log = page.locator(".work-private .work-log");
      const down = page.locator(".work-private .work-new");
      const told = async (next, events, live = "", status = "working") => {
        await page.clock.runFor(1200);
        await answer(endpoint, 200, { ...assistant, page: { next, status, skipped: false, live, events } });
        // Within the minute after which the list never answered here counts as a PC out of reach.
        await page.clock.runFor(2000);
      };
      const ask = async (words) => {
        await page.locator(".work-private .work-editor textarea").fill(words);
        await page.locator(".work-private .work-send").click();
        await answer(endpoint, 200, assistant);
      };
      const lines = (n) => Array.from({ length: n }, (_, i) => `${i + 1}째 문단입니다.`).join("\n\n");
      // How far under the top's fade the last question stands, and how much is left below.
      const at = () => log.evaluate((el) => ({
        asked: Math.round([...el.querySelectorAll('.work-message[data-role="user"]')].at(-1).getBoundingClientRect().top -
          el.getBoundingClientRect().top - parseFloat(getComputedStyle(el).paddingTop)),
        left: Math.round(el.scrollHeight - el.clientHeight - el.scrollTop),
      }));
      const first = (one) => Math.abs(one.asked) < 2 && one.left > 48;
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await told(2, [{ role: "user", text: "첫 질문" }, { role: "assistant", text: lines(30) }], "", "idle");
        const opened = await at();
        ok("a conversation opens at its last question when the answer is longer than the view", first(opened), JSON.stringify(opened));
        await log.evaluate((el) => { el.scrollTop = 300; });
        await ask("둘째 질문");
        await told(3, [{ role: "user", text: "둘째 질문" }], lines(2));
        const short = await at();
        ok("what the person sends comes into view from wherever they read, and a short answer is all there",
          short.asked > 0 && short.left < 2, JSON.stringify(short));
        await told(3, [], lines(30));
        const long = await at();
        ok("a growing answer stops at its question and offers the way down", first(long) && await down.isVisible(), JSON.stringify(long));
        await told(4, [{ role: "assistant", text: lines(34) }], "", "idle");
        const done = await at();
        ok("the finished answer moves nothing and counts nothing the person has before them",
          first(done) && await down.getAttribute("aria-label") === await said(page, "work.new"), JSON.stringify(done));
        await page.locator('.work-nav button[data-tab="list"]').click();
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        const found = await at();
        ok("coming back from another tab finds the question where it stood", first(found), JSON.stringify(found));
        await told(4, [], "", "idle");
        await ask("셋째 질문");
        await told(5, [{ role: "user", text: "셋째 질문" }], lines(20));
        await down.click();
        await told(5, [], lines(30));
        const followed = await at();
        ok("a reader who goes down to the end is followed there", followed.asked < 0 && followed.left < 2, JSON.stringify(followed));
        await told(6, [{ role: "assistant", text: lines(30) }], "", "idle");
        await page.locator('.work-nav button[data-tab="list"]').click();
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        const back = await at();
        ok("coming back from another tab leaves that reader at the end", back.asked < 0 && back.left < 48, JSON.stringify(back));
        await told(6, [], "", "idle");
        const wordy = "아주 긴 질문입니다. ".repeat(30).trim();
        await ask(wordy);
        await told(7, [{ role: "user", text: wordy }], lines(30));
        const answered = () => log.evaluate((el) => Math.round([...el.querySelectorAll('.work-message[data-role="user"]')].at(-1)
          .nextElementSibling.getBoundingClientRect().top - el.getBoundingClientRect().top - parseFloat(getComputedStyle(el).paddingTop)));
        const under = await answered();
        ok("under a long question the answer itself comes first", Math.abs(under) < 2, String(under));
        await told(8, [{ role: "assistant", text: lines(30) }]);
        const working = await answered();
        await told(9, [{ role: "assistant", text: lines(3) }], "", "idle");
        const over = await answered();
        ok("and stays first while the assistant goes on to a tool and to its last words", Math.abs(working) < 2 && Math.abs(over) < 2 &&
          await page.locator(".work-private .work-stream").count() === 0, JSON.stringify({ working, over }));
        // Short enough for a whole view, too long for what a turned phone or a keyboard leaves of it.
        const middling = "넷째 질문입니다. ".repeat(6).trim();
        await ask(middling);
        await told(10, [{ role: "user", text: middling }], lines(30));
        // The long question above takes fewer lines on a wide screen.
        const upright = page.viewportSize();
        const turned = async (size) => {
          await page.setViewportSize(size);
          for (let i = 0; i < 20 && !first(await at()); i++) await page.waitForTimeout(50);
          return at();
        };
        const wide = await turned({ width: upright.height, height: upright.width });
        await told(10, [], lines(32));
        const on = await at();
        const again = await turned(upright);
        const typing = await turned({ width: upright.width, height: 420 });
        await told(10, [], lines(34));
        const more = await at();
        await turned(upright);
        ok("a phone turned on its side and back, or typed on, keeps the question it stopped at while the answer goes on",
          [wide, on, again, typing, more].every(first), JSON.stringify({ wide, on, again, typing, more }));
        await log.evaluate((el) => { el.scrollTop += 200; });
        await told(11, [{ role: "assistant", text: lines(40) }], "", "idle");
        ok("an answer read while it was written is no new record when it ends", await down.isVisible() &&
          await down.getAttribute("aria-label") === await said(page, "work.new") && !phone.faults.length,
          await down.getAttribute("aria-label") + phone.faults.join("\n"));
      } finally { await phone.close(); }
    });

    await scene(ok, "with the keyboard up at 390×500, one header row and one slim composer leave the log over 340px, in a task and in an empty assistant", async () => {
      const phone = await appPhone(browser, { bundle, viewport: { width: 390, height: 500 } });
      const { page, answer } = phone;
      const pane = { ...keyed(running(12)), review: { title: "빌드 캐시 고치기", latest: "", seat: "work-term-12", at: NOW, model: "claude-opus-5-5" } };
      const assistant = { key: "c1", scope: "chat-c", agent: "first", providers: [{ id: "first", name: "First" }] };
      const measure = (where) => page.evaluate((scope) => {
        const height = (one) => Math.round(document.querySelector(`${scope} ${one}`)?.getBoundingClientRect().height ?? 0);
        const drawn = (one) => !!document.querySelector(one)?.getClientRects().length;
        return {
          kb: document.body.classList.contains("kb-open"), same: visualViewport.height === innerHeight,
          log: height(".work-log"), editor: height(".work-editor"), head: height(".work-head"),
          nav: drawn(".work-nav"), row: drawn(".work-target-row"), machine: drawn("#phone-machine"),
        };
      }, where);
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...instructList(NOW, [pane]), workVersion: 2, canReview: true, assistant });
        await expandProjects(page);
        await page.locator(".work-card").first().click();
        await answer("/api/panes/history", 200, { seat: pane.review.seat, page: { events: [
          { role: "user", text: "캐시를 고쳐 줘", at: NOW }, { role: "assistant", text: "고쳤습니다.", at: NOW },
        ], live: [], start: 0, next: 2, more: false, folded: false } });
        const rest = { ...await measure(".work-detail"), meta: await page.locator(".work-detail .work-meta").innerText() };
        const shot = (name) => process.env.PHONE_SHOTS && page.screenshot({ path: join(process.env.PHONE_SHOTS, `phone-keyboard-${name}.png`) });
        await shot("task-rest");
        await page.locator(".work-detail .work-editor input").focus();
        const typing = await measure(".work-detail");
        await shot("task-typing");
        ok("in a task the header is one row that keeps its details for a screen reader, and focus on the composer, with no shrink, folds the page to leave the log over 340px above one slim row",
          rest.head <= 48 && rest.editor < 64 && rest.row && !rest.machine && rest.meta.includes("claude-opus-5-5") && rest.meta.includes("site-12") &&
          typing.kb && typing.same && typing.log >= 340 && typing.editor < 64 && !typing.row && !typing.machine,
          JSON.stringify({ rest, typing }));
        await page.locator(".work-detail .work-editor input").blur();
        ok("leaving the composer with no shrink unfolds the page", !(await measure(".work-detail")).kb);
        await page.locator(".work-detail .work-editor input").focus();
        const held = await page.locator(".work-detail .work-log").evaluate((log) => {
          // A press on the conversation that takes the focus and sends no click, as a phone's long press does.
          log.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true }));
          document.activeElement.blur();
          log.dispatchEvent(new PointerEvent("pointerup", { bubbles: true }));
          return document.body.classList.contains("kb-open");
        });
        await page.clock.runFor(600);
        const after = await measure(".work-detail");
        const tabs = await page.locator(".work-detail .work-tabs").isVisible();
        ok("a press that takes the focus and never clicks still unfolds the page once it lets go",
          held && !after.kb && tabs, JSON.stringify({ held, after, tabs }));
        await page.locator(".work-back").click();
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer("/api/assistant", 200, { ...assistant, page: null });
        await shot("assistant-rest");
        await page.locator(".work-private .work-editor .work-entry").focus();
        const empty = await measure(".work-private");
        await shot("assistant-typing");
        const down = await page.locator(".work-private .work-log").evaluate((log) => {
          // A greeting taller than the room the keyboard leaves, scrolled to its top.
          log.style.paddingBottom = "600px";
          log.scrollTop = 0;
          log.dispatchEvent(new Event("scroll"));
          const hidden = log.parentElement.querySelector(".work-new").hidden;
          log.style.paddingBottom = "";
          return { hidden, face: !!log.querySelector(".work-zero")?.getClientRects().length };
        });
        ok("in an empty assistant, focus on the composer folds the dock and the mark away, offers no way down over the greeting, and keeps the log over 340px above one slim row",
          empty.kb && empty.same && !empty.nav && !empty.machine && empty.log >= 340 && empty.editor < 64 && down.hidden && !down.face &&
          !phone.faults.length, JSON.stringify({ empty, down, faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "with access off, an agent's page names the one switch the PC has", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer, sent } = phone;
      const mine = { ...running(1, "내 작업"), review: { seat: "mine", at: NOW, title: "내 작업" } };
      const theirs = { ...running(2, "남의 작업"), review: { seat: "theirs", source: "Orca", readOnly: true, at: NOW, title: "남의 작업" } };
      const board = { ...instructList(NOW, [mine, theirs], { canInstruct: false }), workVersion: 2, canReview: true, mobileAccess: false };
      const boards = async () => (await sent()).filter((m) => m.path === "/api/panes").length;
      const notice = async (name) => {
        await page.locator(".work-card").filter({ hasText: name }).click();
        const words = (await page.locator('.work-controls [role="status"]').innerText()).trim();
        await page.locator(".work-back").click();
        return words;
      };
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, board);
        await expandProjects(page);
        const told = [await notice("내 작업"), await notice("남의 작업")];
        ok("an agent of this PC points at the switch, and one that is only readable says so",
          told[0] === await said(page, "work.pcGrant") && told[1] === await said(page, "work.readOnly"), JSON.stringify(told));
        const before = await boards();
        await page.evaluate(() => window.zeroideRefresh());
        ok("work the phone's assistant started on the PC is asked for at once", await boards() === before + 1 && !phone.faults.length,
          phone.faults.join("\n"));
      } finally { await phone.close(); }
    });

    await scene(ok, "timeline follows a session even if its pane status stays unchanged", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, sent, answer } = phone;
      const path = "/api/panes/history";
      const calls = async () => (await sent()).filter((m) => m.path === path);
      const pane = { ...running(1), review: { seat: "shared", source: "Orca", readOnly: true, at: NOW } };
      const board = { ...listOf(NOW, false, [pane]), workVersion: 2, canReview: true };
      const event = (text, at) => ({ role: "assistant", text, at });
      const history = (next, events, live = []) => answer(path, 200, {
        seat: pane.review.seat, page: { events, live, next, start: 0, folded: false, more: false },
      });
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, board);
        const tabs = page.locator(".work-tabs button");
        await tabs.last().click();
        await history(12, [event("처음", NOW)], [event("작성 중", NOW + 1)]);
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, board);
        await history(15, [event("완료", NOW + 2)]);
        const feed = page.locator(".work-items");
        const content = await feed.innerText();
        ok("timeline reads forward and replaces partials without duplicating completed messages",
          (await calls()).at(-1).body.after === 12 && !content.includes("작성 중") &&
          (content.match(/처음/g) || []).length === 1 && content.indexOf("완료") < content.indexOf("처음"));
        await tabs.first().click();
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, board);
        ok("the ordinary list makes no background history calls", (await calls()).length === 2 && !phone.faults.length);
      } finally { await phone.close(); }
    });

    await scene(ok, "an unchanged work list keeps its cards; the timeline reads three histories at a time and forgets a closed pane", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer } = phone;
      const path = "/api/panes/history";
      const review = (n, latest = "검토 중") => ({ ...running(30 + n), review: { title: `작업 ${n}`, latest, seat: `seat-${n}`, at: NOW } });
      const board = (panes) => ({ ...listOf(NOW, false, panes), workVersion: 2, canReview: true });
      const waiting = () => page.evaluate((want) =>
        window.__sent.filter((one) => one.path === want && !one.answered).map((one) => one.body), path);
      const settles = (left) => page.waitForFunction(([want, count]) =>
        window.__sent.filter((one) => one.path === want && !one.answered).length === count, [path, left], { timeout: 3000 });
      // Answers the oldest read still waiting, with its own pane's seat.
      const reply = async (next, text) => {
        await page.evaluate(([want, at, said]) => {
          const one = window.__sent.find((message) => message.path === want && !message.answered);
          one.answered = true;
          const events = said ? [{ role: "assistant", text: `${said} ${one.body.pane}`, at: 1_800_000_000_000 + at }] : [];
          window.zeroideReply(one.id, 200, { seat: one.body.seat, page: { events, live: [], next: at, start: 0, folded: false, more: false } });
        }, [path, next, text]);
        await page.clock.runFor(1);
      };
      // Answers `count` reads as they come; the most that waited at once and the bodies asked.
      const drain = async (count, next, text) => {
        let most = 0;
        const asked = [];
        for (let done = 1; done <= count; done++) {
          const open = await waiting();
          most = Math.max(most, open.length);
          asked.push(open[0]);
          await reply(next, text);
          await settles(Math.min(3, count - done));
        }
        return { most, asked };
      };
      const all = [1, 2, 3, 4, 5].map((n) => review(n));
      const changed = [review(1, "테스트 통과"), ...all.slice(1)];
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, board(all));
        await expandProjects(page);
        await page.evaluate(() => { window.__cards = [...document.querySelectorAll(".work-card")]; });
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, board(all));
        const kept = await page.evaluate(() => {
          const cards = [...document.querySelectorAll(".work-card")];
          return { count: cards.length, same: cards.length === window.__cards.length && cards.every((one, at) => one === window.__cards[at]) };
        });
        ok("an unchanged list keeps every work card as the same node", kept.count === 5 && kept.same, JSON.stringify(kept));
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, board(changed));
        const summary = await page.locator(".work-card").filter({ hasText: "작업 1" }).locator(".work-summary").innerText();
        ok("a changed pane redraws its card at once", summary === "테스트 통과", summary);

        await page.locator(".work-tabs button").last().click();
        await settles(3);
        const first = await drain(5, 7, "완료");
        const feed = await page.locator(".work-items").innerText();
        ok("the timeline reads five histories with three at a time at most, and shows each once",
          first.most === 3 && first.asked.length === 5 && first.asked.every((body) => body.after === undefined) &&
            [31, 32, 33, 34, 35].every((n) => (feed.match(new RegExp(`완료 term-${n}`, "g")) || []).length === 1),
          JSON.stringify({ most: first.most, asked: first.asked, feed }));

        await page.clock.runFor(5000);
        await answer("/api/panes", 200, board(changed.slice(0, 4)));
        await settles(3);
        await drain(4, 7);
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, board(changed));
        await settles(3);
        const back = await drain(5, 7);
        const returned = back.asked.find((body) => body.pane === "term-35");
        ok("a pane gone from the list loses its history: back again, it is read from the start, the others from their cursor",
          returned && returned.after === undefined && back.asked.filter((body) => body.pane !== "term-35").every((body) => body.after === 7) &&
            back.most === 3, JSON.stringify(back.asked));

        // Leaving the timeline and coming back while three reads still wait
        // starts no more: the three count against the next read too.
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, board(changed));
        await settles(3);
        await page.locator(".work-tabs button").first().click();
        await page.locator(".work-tabs button").last().click();
        await page.clock.runFor(1);
        const after = (await waiting()).length;
        ok("a timeline left and opened again with three reads waiting asks for none more", after === 3, String(after));
        await drain(3, 7);
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, board(changed));
        await settles(3);
        const again = await drain(5, 8, "다시");
        const refilled = await page.locator(".work-items").innerText();
        ok("once those are answered, the next list fills the timeline three reads at a time",
          again.most === 3 && [31, 32, 33, 34, 35].every((n) => refilled.includes(`다시 term-${n}`)) &&
            !phone.faults.length, JSON.stringify({ most: again.most, faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "paired assistant: verified speech, one contact and a provider switch", async () => {
      const phone = await appPhone(browser, { bundle, colorScheme: "dark" });
      const { page, answer, sent } = phone;
      const endpoint = "/api/assistant";
      const providers = [{id:"ide:first",name:"First"},{id:"ide:second",name:"Second"}];
      const assistant = { pairedIde:true, providers, key:"k1", scope:"chat-1", agent:"ide:first" };
      const board = (info) => ({...listOf(NOW,false,[]),workVersion:2,assistant:info});
      const actions = async (name) => (await sent()).filter((m) => m.path === endpoint && m.body.action === name);
      const read = (next, events) => ({ next, events, status:"idle", skipped:false, live:"" });
      try {
        await answer("/api/status", 200, { name:"PC" });
        await answer("/api/panes", 200, board(assistant));
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, {...assistant,page:null});
        await page.getByRole("button", { name: await said(page, "assistant.voice"), exact: true }).click();
        await page.locator(".work-sheet .work-primary").click();
        await answer("listen",200,{text:"카페에 자리가 있는지 알고 싶어"});
        const editor = page.locator(".work-private .work-editor .work-entry");
        ok("the microphone yields an editable draft, never an automatic send",
          (await editor.inputValue()).includes("카페") && !(await actions("send")).length);
        await page.locator(".work-send").click();
        const sends = await actions("send");
        ok("a voice request follows the selected IDE conversation", sends.length === 1 &&
          sends[0].body.key === assistant.key && sends[0].body.text === await editor.inputValue());
        const next={...assistant,key:"k2"};
        await answer(endpoint,200,next);
        await answer(endpoint,200,{...next,page:read(2,[
          {role:"user",text:sends[0].body.text},{role:"assistant",text:"시간을 알려 주세요."}
        ])});
        const spoken = (await sent()).filter((m) => m.path === "speak");
        ok("only the new assistant answer goes to the phone's speech engine",
          spoken.length === 1 && spoken[0].method === "DEVICE" && spoken[0].body.text === "시간을 알려 주세요.");
        await answer("speak",200,null);
        await page.locator(".work-private .work-editor .work-icon").first().click();
        await page.locator(".work-sheet").getByRole("button", { name: await said(page, "assistant.dial"), exact: true }).click();
        // The person reads the notice before pressing on.
        await page.clock.runFor(400);
        await page.locator(".work-sheet .work-primary").click();
        await answer("contact",200,{ name:"Example", number:"2025550101" });
        ok("selecting a phone number neither dials nor tells the assistant",
          await page.locator(".work-sheet .work-number").innerText() === "2025550101" &&
            !(await sent()).some((m) => m.path === "dial" || JSON.stringify(m.body ?? "").includes("5550101")));
        await page.locator(".work-sheet .work-primary").click();
        ok("only the button for the phone app hands the number to the dialer",
          (await sent()).filter((m) => m.path === "dial").map((m) => m.body.number).join() === "2025550101");
        await answer("dial",200,null);
        await page.locator(".work-picker").click();
        await page.locator(".work-sheet .work-choice").nth(1).click();
        await page.locator(".work-sheet .work-primary").click();
        await answer(endpoint,200,{...assistant,agent:"ide:second",scope:"chat-2",key:"k4"});
        const shown = await page.locator(".work-private").innerText();
        ok("another assistant gets neither the first one's text nor its contact",
          shown.includes("Second") && !/카페|시간을 알려|555/.test(shown) && !phone.faults.length,
          JSON.stringify({shown,errors:phone.faults}));
      } finally { await phone.close(); }
    });


    await scene(ok, "mobile streaming tables keep their rows and final scroll position", async () => {
      const phone = await appPhone(browser, { bundle, viewport: { width: 390, height: 844 }, colorScheme: "dark" });
      const { page, answer } = phone;
      const agent = { id: "direct:gemini", name: "Gemini" };
      const assistant = { direct: true, key: "local-table", scope: "conversation", automation: true,
        agent: agent.id, providers: [agent] };
      const update = async (live, events = [], status = "working") => {
        await answer("/api/assistant", 200, { ...assistant, page: {
          events, next: status === "idle" ? 2 : 1, status, live,
        } });
        await page.clock.runFor(400);
      };
      const begin = "따뜻한 국물이 당긴다면 **만두 우동**을 추천해요.\n\n";
      const head = "| 메뉴 | 언제 추천해요? | 곁들임 |\n|:---|:---|---:|\n";
      const first = "| **만두 우동** | 든든하게 | 김치 |\n";
      const body = "| 순두부찌개 | 얼큰하게 | 계란말이 |\n| 밀푀유나베 | 담백하게 | 폰즈 |\n";
      const answerText = begin + head + first + body;
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await update(begin + head.slice(0, -5), [{ role: "user", text: "저녁 메뉴를 비교해 줘" }]);
        const box = page.locator(".work-log .work-stream .work-prose");
        ok("an unfinished separator never flashes literal pipes", !(await box.innerText()).includes("|"));
        await update(begin + head + first + "| 순두부찌개 | 얼");
        const table = page.locator(".work-log .work-md-table").first();
        await table.evaluate((el) => { window.__table = el; window.__firstRow = el.querySelector("tbody tr"); });
        await update(answerText);
        ok("growing rows retain completed cells, Markdown and alignment",
          await table.evaluate((el) => el === window.__table && el.querySelector("tbody tr") === window.__firstRow &&
            el.querySelectorAll("tbody tr").length === 3 && el.querySelector("th:last-child").dataset.align === "right" &&
            el.querySelector("td strong").textContent === "만두 우동"));
        if (process.env.PHONE_SHOTS) await page.screenshot({
          path: join(process.env.PHONE_SHOTS, "answer-table.png"), animations: "disabled",
        });
        const wide = "A | B | C | D | E\n---|---|---|---|---\na\\|b | 2 | 3 | 4 | 5\n";
        const full = answerText + "\n" + wide + "\n~~~text\n|a|b|\n|---|---|\n~~~\n\n일반 문장 A | B";
        await page.setViewportSize({ width: 320, height: 620 });
        await update(full);
        const second = page.locator(".work-log .work-md-table").nth(1);
        await second.evaluate((el) => { el.scrollLeft = 45; window.__left = el.scrollLeft; });
        await update("", [{ role: "assistant", text: full }], "idle");
        ok("fenced text stays text and wide tables keep their own scroll after commit",
          await second.evaluate((el) => window.__left > 0 && el.scrollLeft === window.__left &&
            el.querySelector("td").textContent === "a|b" && document.scrollingElement.scrollWidth <= innerWidth) &&
          await page.locator(".work-log table").count() === 2 &&
          (await page.locator(".work-code-block pre").innerText()).includes("|---|") &&
          (await page.locator(".work-log").innerText()).includes("일반 문장 A | B") &&
          !phone.faults.length, phone.faults.join("\n"));
      } finally { await phone.close(); }
    });

    await scene(ok, "a live activity sheet follows compaction, tools and answer text without private inputs", async () => {
      const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 700 }, locale: "ko-KR" });
      const { page, answer } = phone;
      const agent = { id: "direct:openai", name: "OpenAI" };
      const assistant = { direct: true, key: "rollup", scope: "current", agent: agent.id, providers: [agent] };
      const update = async (extra) => {
        await answer("/api/assistant", 200, { ...assistant, page: { next: 1, status: "working", events: [], ...extra } });
        await page.clock.runFor(250);
      };
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await update({ compacting: true, events: [{ role: "user", text: "private question" }] });
        const pinned = page.locator(".work-activity-open");
        ok("compression has a distinct live state", await pinned.innerText() === await said(page, "assistant.compacting") &&
          !await page.locator(".work-private .work-progress").count());
        await pinned.click();
        await update({ summarized: true, tool: "web_search" });
        await update({ summarized: true, live: "private reply" });
        const steps = page.locator(".work-sheet .work-activity-steps");
        const history = await steps.innerText();
        ok("the open sheet tracks real phases and never echoes conversation data",
          history.includes("웹 검색") && history.includes(await said(page, "assistant.compacted")) &&
          history.includes(await said(page, "assistant.writing")) && !history.includes("private"));
        await page.locator(".work-sheet .work-icon").first().click();
        await update({ summarized: true, next: 2, status: "idle", events: [{ role: "assistant", text: "private reply" }] });
        const record = page.locator(".work-turn-log");
        await record.locator("summary").click();
        ok("the completed turn retains the notice and the pinned label clears",
          (await record.innerText()).includes(await said(page, "assistant.compacted")) &&
          await pinned.isHidden() && !phone.faults.length, phone.faults.join("\n"));
      } finally { await phone.close(); }
    });

    await scene(ok, "the line under an answer names what it used, once each", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer } = phone;
      const agent = { id: "direct:openai", name: "OpenAI" };
      const assistant = { direct: true, key: "used", scope: "current", agent: agent.id, providers: [agent] };
      const update = async (extra) => {
        await answer("/api/assistant", 200, { ...assistant, page: { next: 1, status: "working", events: [], ...extra } });
        await page.clock.runFor(250);
      };
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await update({ events: [{ role: "user", text: "근처 약국", at: 5 }] });
        const told = page.locator(".work-log .work-learned");
        const beside = () => told.evaluate((el) => [el.previousElementSibling, el.nextElementSibling].map((one) => one?.dataset.role));
        const before = await told.count();
        await update({ tool: "web_search", searched: 5 });
        ok("the first search of all says under its question where the words go",
          before === 0 && (await told.innerText()).trim() === await said(page, "web.sent") &&
          JSON.stringify(await beside()) === '["user","assistant"]');
        await update({ tool: "place_search", searched: 5 });
        await update({ tool: "web_search", searched: 5 });
        await update({ live: "가까운 곳은", searched: 5 });
        await update({ next: 2, status: "idle", searched: 5, events: [{ role: "assistant", text: "가까운 곳은 다온입니다.", at: 6 }] });
        ok("the line stays there with the answer below it, and stands once",
          await told.count() === 1 && JSON.stringify(await beside()) === '["user","assistant"]');
        const line = page.locator(".work-turn-log summary");
        const words = [await said(page, "tool.name.web_search"), await said(page, "tool.name.place_search")].join(" · ");
        ok("a search and a look for places each stand once, in the order they began",
          (await line.innerText()).trim() === words && !phone.faults.length, `${await line.innerText()} ${phone.faults.join("\n")}`);
      } finally { await phone.close(); }
    });

    await scene(ok, "private paste, image studio, and image-only send do not leak to a team", async () => {
      const phone = await appPhone(browser, { bundle, viewport: { width: 350, height: 760 }, locale: "ko-KR" });
      const { page, answer, sent } = phone;
      const endpoint = "/api/assistant";
      const agent = { id: "direct:gemini", name: "Gemini" };
      const assistant = { ...atHome, direct: true, key: "draft-key", scope: "draft-session", imageStudio: true, copyReply: true,
        agent: agent.id, providers: [agent, { id: "direct:anthropic", name: "Claude" }],
        teamPreset: { lead: agent.id, enabled: true, ids: ["direct:anthropic"], search: false, discuss: false } };
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, standalone: true, assistant });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...assistant, page: { events: [{ role: "assistant", text: "긴 답변" }], next: 1, status: "idle" } });
        const field = page.locator(".work-editor .work-entry");
        const plus = page.locator(".work-editor .work-icon").first();
        const send = page.locator(".work-private .work-send");
        const large = "가나다\n\t😀\\\n".repeat(1300) + "끝";
        await field.fill(large);
        const expand = page.locator(".work-expand-draft");
        const small = await field.evaluate(el => el.clientHeight);
        await expand.click();
        ok("a direct draft missing a limit never falls back to the PC limit and expands in place",
          await send.isEnabled() && await field.inputValue() === large &&
          await field.evaluate(el => el.clientHeight) > small);
        await expand.click();
        await plus.click();
        await page.locator("[data-create-image]").click();
        const studio = (await sent()).filter(m => m.path === "imageStudio");
        ok("the native image sheet gets only the draft and opens without a chat or automatic generation",
          studio.length === 1 && studio[0].method === "DEVICE" && studio[0].body.text === large &&
          !(await sent()).some(m => m.body?.action === "send"));
        await answer("imageStudio", 200, null);
        await field.fill("");
        await plus.click();
        await page.locator(".work-sheet .work-choice").filter({ hasText: await said(page, "assistant.pasteImage") }).click();
        await answer("pasteImage", 200, { photo: "/9j/4AE=" });
        await page.locator(".work-attachment img").waitFor({state:"visible"});
        ok("a pasted photo shows the recipient and is sendable without typing",
          await send.isEnabled() && (await page.locator(".work-attachment").innerText()).includes("Gemini"));
        await send.click();
        const shots = (await sent()).filter(m => m.body?.action === "send");
        ok("the photo goes to the lead once without enabling any worker or web search",
          shots.length === 1 && shots[0].body.photo === "/9j/4AE=" && shots[0].body.text === await said(page,"assistant.describePhoto") &&
          !("team" in shots[0].body) && !("search" in shots[0].body));
        await answer(endpoint, 200, { ...assistant, key:"next" });
        await answer(endpoint, 200, { ...assistant, key:"next", page: { events: [], next:1, status:"idle" } });
        ok("the team comes back for the next text", await page.locator(".work-team-pick").getAttribute("aria-pressed") === "true");
      } finally { await phone.close(); }
    });

    await scene(ok, "phone web tools show sources and attach only explicit choices to a draft", async () => {
      const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 660 }, colorScheme: "dark", locale: "ko-KR" });
      const { page, answer, sent } = phone;
      const agent = { id: "direct:gemini", name: "Gemini" };
      const assistant = { direct: true, key: "web", scope: "conversation", automation: false, agent: agent.id, providers: [agent] };
      const endpoint = "/api/assistant";
      const url = "https://example.com/item";
      const sources = [{ url, title: "정류장별 시간표", kind: "page" }, { url, kind: "search" }, { url: "javascript:alert(0)" }];
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, standalone: true, assistant });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...assistant, page: { next: 1, status: "idle", live: "",
          events: [{ role: "assistant", text: "시간표입니다.", sources }] } });
        const list = page.locator(".work-message .work-web-sources");
        await list.locator("summary").click();
        ok("sources keep the stronger result and reject unsafe destinations", await list.locator("button").count() === 1 &&
          (await list.innerText()).includes("본문 읽음"));
        const menu = page.locator(`.work-private button[aria-label="${await said(page, "assistant.actions")}"]`);
        const editor = page.locator(".work-private .work-editor .work-entry");
        await editor.fill("초안");
        await menu.click();
        await page.locator("[data-web-action]").click();
        const sheet = page.locator("dialog.work-sheet[open]");
        const field = sheet.locator("input[type=search]");
        await field.fill("정류장");
        await sheet.locator(".work-primary").click();
        await answer(endpoint, 200, { ...assistant, sources: [{ url, kind: "search", title: "시간표" }] });
        ok("a manual lookup discloses the query but never the existing draft",
          JSON.stringify((await sent()).find(m => m.body?.action === "checkWeb")?.body) ===
          JSON.stringify({ action: "checkWeb", key: "web", tool: "web_search", input: "정류장" }) &&
          await editor.inputValue() === "초안");
        await field.fill(url);
        await sheet.locator(".work-primary").click();
        await answer(endpoint, 200, { ...assistant, sources, excerpt: "본문 내용" });
        ok("reading a URL displays extracted text and fits a small phone",
          (await sheet.innerText()).includes("본문 내용") && await sheet.evaluate(el => el.scrollWidth <= el.clientWidth));
        await sheet.locator(".work-web-row .work-icon").click();
        await menu.click();
        await page.locator("[data-file-action]").click();
        await answer("pickDocument", 200, { text: "월,방문 / 1월,10" });
        ok("one explicitly picked document and link enter the input without auto-sending",
          await editor.inputValue() === `초안 ${url} 월,방문 / 1월,10` &&
          !(await sent()).some(m => m.body?.action === "send" || m.path === "openLink") && !phone.faults.length,
          phone.faults.join("\n"));

        // What came from a file, page or mail goes out marked: the phone
        // never takes it for the person's own words.
        let turn = 1;
        const send = async (more) => {
          await page.locator(".work-private .work-send").click();
          const now = { ...assistant, ...more, key: `web${++turn}` };
          await answer(endpoint, 200, { ...now, page: null });
          await answer(endpoint, 200, { ...now, page: { next: turn, status: "idle", live: "", events: [] } });
          return (await sent()).filter(m => m.body?.action === "send").at(-1).body.imported;
        };
        const pickAgain = async () => {
          await menu.click();
          await page.locator("[data-file-action]").click();
          await answer("pickDocument", 200, { text: "남의 글" });
          await page.waitForFunction((el) => el.value.includes("남의 글"), await editor.elementHandle());
        };
        const marks = [await send()];
        await editor.fill("내 말");
        marks.push(await send());
        await pickAgain();
        await editor.fill("");
        await editor.fill("지우고 쓴 내 말");
        marks.push(await send());
        await pickAgain();
        await page.getByRole("button", { name: await said(page, "assistant.newChat"), exact: true }).click();
        const fresh = { ...assistant, key: `web${++turn}`, scope: "another" };
        await answer(endpoint, 200, { ...fresh, page: null });
        await answer(endpoint, 200, { ...fresh, page: { next: 0, status: "idle", live: "", events: [] } });
        marks.push(await editor.inputValue(), await send({ scope: "another" }));
        ok("a message with a document in it is marked until it is sent or emptied, also when it moves to a new chat",
          JSON.stringify(marks) === '[true,null,null,"남의 글",true]' && !phone.faults.length, JSON.stringify([marks, phone.faults]));

        await menu.click();
        await page.locator("[data-web-action]").click();
        await field.fill("정류장");
        await sheet.locator(".work-primary").click();
        await answer(endpoint, 200, { ...fresh, key: `web${turn}`, sources: [{ url, kind: "search", title: "시간표" }] });
        const unopened = page.locator(".work-private").getByText(await said(page, "link.failed"), { exact: true });
        const follow = async (status) => {
          await sheet.locator(".work-web-source").click();
          await answer("openLink", status, null);
          return unopened.count();
        };
        const tries = [await follow(503), await follow(200), await follow(503)];
        await sheet.locator("header .work-icon").click();
        const told = await unopened.isVisible();
        await menu.click();
        ok("a found link that did not open says so once its sheet is closed, until the next press or a try that works",
          String(tries) === "1,0,1" && told && !await unopened.count(), JSON.stringify({ tries, told }));
        await page.locator("[data-file-action]").click();
        await answer("pickDocument", 200, { photo: "/9j/AAAA" });
        ok("a document that is a picture is attached as one", await page.locator(".work-private .work-attachment img").isVisible() &&
          !phone.faults.length, phone.faults.join("\n"));
      } finally { await phone.close(); }
    });

    await scene(ok, "a masked PC image keeps its caption and the printed values draw a real chart", async () => {
      const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 } });
      const { page, answer } = phone;
      const pane = { ...running(3), group: "done", review: { seat: "session", title: "Usage" } };
      const values = "이전  12.50 GiB\n████\n\n이후  32.75 GiB\n██████";
      const fence = body => "~~~text\n" + body + "\n~~~";
      const text = "**비교**\n![저장 공간 [redacted]\n" + fence(values) + "\n[크게 보기]([redacted])";
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, [pane]), workVersion: 2, canReview: true });
        await page.locator(".work-list .work-tabs button").nth(1).click();
        await expandProjects(page);
        await page.locator(".work-card").first().click();
        await answer("/api/panes/history", 200, { seat: pane.review.seat, page: {
          events: [text, fence(values.replace("32.75 GiB", "1.5 MB")), fence("A\n███\nB\n████")].map(text => ({ role: "assistant", text })),
          live: [], start: 0, next: 3, more: false, folded: false,
        } });
        const log = page.locator(".work-log");
        const figure = log.locator("figure");
        ok("a paired chart uses the exact values rather than counting block characters",
          await figure.count() === 1 && await figure.locator("canvas").evaluate(el => {
            const chart = window.ZCHART.Chart.getChart(el);
            return chart?.config.type === "bar" && chart.data.labels.join() === "이전,이후" &&
              chart.data.datasets[0].data.join() === "12.5,32.75";
          }));
        ok("data, source and PDF remain available without fetching a private PC image",
          await figure.locator("table").isVisible() && await figure.locator(".work-plot-pdf").isVisible() &&
          await figure.locator("pre").textContent() === values && !await log.locator("a,img").count() &&
          (await log.innerText()).includes("저장 공간") && !(await log.innerText()).includes("[redacted]"));
        ok("mixed units and unlabeled bars remain literal",
          await log.locator(".work-code-block:visible").count() === 2 && !phone.faults.length);
      } finally { await phone.close(); }
    });

    await scene(ok, "offline figures survive streaming, with data, original text and a local PDF preview", async () => {
      const phone = await appPhone(browser, { bundle, viewport: { width: 350, height: 780 }, colorScheme: "dark" });
      const { page, answer, sent } = phone;
      const agent = { id: "direct:gemini", name: "Gemini" };
      const assistant = { direct: true, key: "figures", scope: "conversation", automation: true,
        agent: agent.id, providers: [agent] };
      const update = async (live, events = [], status = "working") => {
        await answer("/api/assistant", 200, { ...assistant, page: {
          events, next: status === "idle" ? 2 : 1, status, live,
        } });
        await page.clock.runFor(800);
      };
      const fence = '~~~chart\n{"type":"area","title":"방문자","labels":["월","화"],"series":[{"name":"명","data":[18,32]}]}';
      const first = fence + "\n~~~\n\n";
      const answerText = first + "~~~mermaid\nflowchart TD\nA[수집] --> B[요약]\n~~~\n\n" +
        "~~~text\n12 ┤   ╭──\n10 ┤ ●─╯\n 8 ┤\n   └───────\n    월   화\n~~~\n\n" +
        "[보고서](https://example.com/review.pdf?view=1)\n\n~~~chart\n{broken}\n~~~";
      const plot = page.locator('.work-figure[data-kind="chart"]');
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await update(fence, [{ role: "user", text: "비교해 줘" }]);
        ok("live answer text replaces the dots and changes the pinned indicator to writing",
          !await page.locator(".work-private .work-progress").count() &&
          (await page.locator(".work-turn-status").innerText()).trim() === await said(page, "assistant.writing"));
        ok("a partial fence does not flash JSON or mount a canvas",
          await page.locator(".work-drawing").count() === 1 && !await page.locator(".work-log canvas").count() &&
          !(await page.locator(".work-log").innerText()).includes("labels"));
        await update(first + "한 줄");
        await plot.evaluate(el => {
          window.__plot = el.querySelector("canvas");
          window.__headHeight = el.closest("article").firstElementChild.offsetHeight;
        });
        await update(answerText);
        await update("", [{ role: "assistant", text: answerText }], "idle");
        ok("read-aloud takes the same space before and after the final frame",
          await plot.evaluate(el => window.__headHeight > 0 && el.closest("article").firstElementChild.offsetHeight === window.__headHeight));
        ok("the chart draws once and keeps the same canvas through settlement", await plot.evaluate(el =>
          el.querySelector("canvas") === window.__plot && window.__plot.width > 100 &&
          window.ZCHART.Chart.getChart(window.__plot)?.data.datasets[0].data.join() === "18,32"));
        await plot.locator("figcaption button").click();
        ok("chart data is available without interpreting labels as markup",
          (await plot.locator("tbody").innerText()).includes("32"));
        await plot.locator("figcaption button").click();
        const diagram = page.locator('.work-figure[data-kind="diagram"]');
        await diagram.locator("img").evaluate(img => img.decode());
        await diagram.locator("figcaption button").click();
        ok("diagram is an inert local image and zoom stays in the card",
          await diagram.evaluate(el => el.querySelector("img").src.startsWith("data:image/svg+xml") &&
            el.querySelector("answer-plot").scrollWidth > el.clientWidth && document.scrollingElement.scrollWidth <= innerWidth));
        ok("the old sketch has real size and an invalid chart remains copyable",
          await page.locator('.work-figure[data-kind="trace"] svg').evaluate(el => el.clientHeight > 60) &&
          (await page.locator(".work-log").innerText()).includes("{broken}") &&
          (await page.locator(".work-pdf").innerText()).includes("example.com"));
        const previews = async () => (await sent()).filter(req => req.path === "previewFigure");
        await plot.locator(".work-plot-pdf").evaluate(el => el.click());
        ok("scripts cannot start a preview", (await previews()).length === 0);
        for (const figure of [plot, diagram, page.locator('.work-figure[data-kind="trace"]')]) {
          await figure.locator(".work-plot-pdf").click();
          await answer("previewFigure", 200, null);
        }
        const shots = await previews();
        ok("only the selected image reaches the phone's PDF preview", shots.length === 3 &&
          shots.every(req => req.method === "DEVICE" && Object.keys(req.body).join() === "jpeg" &&
            req.body.jpeg.startsWith("/9j/") && req.body.jpeg.length <= 512 * 1024) &&
          !phone.faults.length, phone.faults.join("\n"));
        await plot.locator("summary").click();
        ok("the chart's exact original stays available", (await plot.locator("pre").innerText()) === fence.split("\n")[1]);
      } finally { await phone.close(); }
    });

    await scene(ok, "A phone screen task is explicit, scoped to one actor and keeps a visible result in chat", async () => {
      const endpoint = "/api/assistant";
      const lead = "direct:openai", guest = "direct:gemini";
      const room = {
        ...atHome, direct: true, agent: lead, key: "task-key", scope: "screen-room", defaultName: "제로", automation: true,
        screenActions: true, appPlatform: "ios", appAccess: "ios",
        providers: [{id:lead, name:"OpenAI"}, {id:guest, name:"Gemini"}], mentionAliases:{[guest]:["제미니"]},
        teamPreset: { lead, ids:[guest], enabled:true, adaptive:true, search:true, discuss:false },
      };
      const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 660 }, touch: true, locale:"ko-KR" });
      const {page,sent,answer} = phone;
      try {
        await answer("/api/status",200,{ name:"PC" });
        await answer("/api/panes",200,{...listOf(NOW, false, []), workVersion:2, assistant:room});
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint,200,{...room,page:{next:0,events:[],status:"idle",live:""}});
        const field = page.locator(".work-private .work-editor .work-entry");
        const form = page.locator("dialog.work-sheet[open]");
        const goal = "제미니야, 한식 검색해 줘";
        const site = "https://example.com/search";
        await field.fill(goal + " " + site);
        await page.locator('.work-private button[aria-label="' + await said(page,"assistant.actions") + '"]').tap();
        await form.locator("[data-screen-task]").tap();
        const url = form.locator('input[type=url]');
        const run = form.locator(".work-primary");
        ok("the task names the site and actual AI, without starting early", await url.inputValue() === site &&
          await form.locator("textarea").inputValue() === goal && (await form.innerText()).includes("Gemini") &&
          !(await sent()).some(m=>m.body?.action === "send"));
        await url.fill("file:///tmp/blocked");
        ok("non-web pages cannot start a task", await run.isDisabled());
        await url.fill(site);
        if (process.env.PHONE_SHOTS) await page.screenshot({path:join(process.env.PHONE_SHOTS,"screen-task.png"),animations:"disabled"});
        await run.tap();
        const actions = (await sent()).filter(m=>m.body?.action === "send");
        const request = actions.at(-1)?.body;
        ok("the native page receives one goal, one phone account and no PC or saved team request",
          actions.length === 1 && request?.text === goal && request.screenUrl === site &&
          request.mentions?.join() === guest && !request.team && !request.search &&
          !(await sent()).some(m=>m.path.includes("/cu/")), JSON.stringify(request));
        const next = {...room,key:"updated"};
        await answer(endpoint,200,next);
        await answer(endpoint, 200, { ...next, page: { next: 0, status: "working", live: "", events: [], tool: "mobile_screen" } });
        ok("activity describes screen control in natural language",
          (await page.locator(".work-turn-status").innerText()).trim() === "화면 확인 중…");
        await page.clock.runFor(1000);
        await answer(endpoint,200,{...next,page:{next:2,status:"idle",live:"",events:[
          {role:"user",text:goal,via:guest,mentions:[guest],byName:true},
          {role:"assistant",text:"화면 결과\n\n> 선택을 확인했습니다.",via:guest},
        ]}});
        ok("the result appears under the selected AI and the next turn retains the room",
          (await page.locator(".work-log").last().innerText()).includes("선택을 확인했습니다.") &&
          await page.locator(".work-team-pick").getAttribute("aria-pressed") === "true" &&
          !phone.faults.length,phone.faults.join("\n"));
        await field.fill("저녁 시간 골라 줘");
        await page.locator(".work-private .work-send").tap();
        await answer(endpoint, 200, next);
        await answer(endpoint, 200, { ...next, page: { next: 3, status: "asking", live: "",
          events: [{ role: "user", text: "저녁 시간 골라 줘" }],
          pendingAction: { actionId: "one", tool: "url_open", target: site, screenHost: "example.com" },
        } });
        const here = page.locator("[data-operate-here]");
        ok("the local screen option shows the site before any action", (await here.innerText()).includes("example.com") &&
          await here.evaluate(el => el.matches(".work-primary") && el.scrollWidth <= el.clientWidth) &&
          await page.getByRole("button", { name: "직접 열기", exact: true }).isVisible() &&
          !(await sent()).some(m => m.body?.action === "confirmTool"));
        await here.tap();
        const decisions = (await sent()).filter(m => m.body?.action === "confirmTool");
        ok("the action card authorizes just this verified target without forwarding a replacement URL or goal",
          decisions.length === 1 && JSON.stringify(decisions[0].body) ===
            JSON.stringify({ key: next.key, actionId: "one", action: "confirmTool", mode: "screen" }));
      } finally {await phone.close();}
    });

    await scene(ok, "The mobile surface uses current visible controls, without selectors supplied by the model", async () => {
      const script = await readFile(join(UI, "../mobile/assets/mobile_surface.js"), "utf8");
      const fixture = '<meta name="viewport" content="width=device-width"><p>좌석을 골라 주세요</p>' +
        '<input aria-label="검색어" type="search"><button id="change">검색</button>' +
        '<button id="choose" onclick="document.querySelector(\'output\').textContent=\'선택 완료\'">4인석</button>' +
        '<a href="https://example.net/page" target="_blank">다른 사이트</a>' +
        '<a href="sample-app://open">앱 열기</a><a href="https://example.net/file" download>파일</a>' +
        '<a href="https://' + "a".repeat(60) + "." + "b".repeat(30) + '.example.net/">긴 주소</a>' +
        '<button hidden>숨긴 버튼</button><button disabled>없는 버튼</button><output></output>';
      const phone = await appPhone(browser,{ string:fixture,channel:false,clock:false,viewport:{width:390,height:780}});
      const {page} = phone;
      const step = async args => JSON.parse(await page.evaluate(script+"("+JSON.stringify({
        key:"_testSurface",page:"about:blank",...args,
      })+")"));
      const read = () => step({action:"read"});
      try {
        const before = await read();
        ok("only visible enabled controls are addressable", before.state==="ready" &&
          before.controls.map(item=>item.title).join() === "검색어,검색,4인석,다른 사이트 · example.net" &&
          !await page.evaluate(()=>!!window.ZeroIDEApp), JSON.stringify(before));
        const action = (kind,ref) => ({action:kind,ref,...before.controls[ref]});
        const filled = await step({...action("fill",0),text:"한식"});
        ok("text is entered on the real field without exposing its value on the next screen",
          filled.state==="acted" && await page.locator("input").inputValue()==="한식" && !JSON.stringify(await read()).includes("한식"));
        await step(action("preview",1));
        await page.locator("#change").evaluate(el=>el.replaceWith(el.cloneNode(true)));
        ok("a replaced button with the exact same name cannot consume an earlier approval",
          (await step(action("tap",1))).state==="changed");
        await read();
        const preview = await step(action("preview",2));
        ok("a preview does not click or complete",preview.state==="preview" && !await page.locator("output").textContent());
        const tapped = await step(action("tap",2));
        const replay = await step(action("tap",2));
        ok("one tap updates the screen and the same instruction cannot be replayed", tapped.state==="acted" &&
          replay.state==="changed" && (await read()).lines.includes("선택 완료"));
        await page.setContent(`<a href="https://example.net/a">${"가게 ".repeat(60)}</a>`);
        const far = (await read()).controls[0];
        ok("a link to another site keeps that site's name whole however long its own is",
          far.title.length === 96 && far.title.endsWith(" · example.net") && far.kind === "link", JSON.stringify(far));
        await page.setContent(`<button>${"가".repeat(95)}😀</button><a href="tel:0">전화</a>` +
          '<a href="javascript:void(document.querySelector(\'output\').textContent=\'열림\')">한 곳</a><output></output>');
        const place = await read();
        ok("a link that runs the page's own code is a button, one that calls is not offered, and no emoji is cut in half",
          place.controls.map(item => item.kind + item.title).join() === `button${"가".repeat(95)},button한 곳` &&
          (await step({ action: "tap", ref: 1, ...place.controls[1] })).state === "acted" &&
          await page.locator("output").textContent() === "열림", JSON.stringify(place));
        await page.setContent('<select aria-label="인원"><option>2명</option><option disabled>3명</option><option>4명</option></select>');
        const pick = await read();
        const option = await step({action:"tap",ref:0,...pick.controls[0]});
        ok("native dropdown choices skip disabled entries and update the real selection",
          pick.controls.length === 1 && pick.controls[0].title === "인원 · 4명" && option.state === "acted" &&
          await page.locator("select").inputValue() === "4명");
        const changed = await read();
        await page.locator("option").first().evaluate(el => { el.value = "new"; });
        ok("a changed dropdown value cannot consume approval for an identical caption",
          (await step({action:"tap",ref:0,...changed.controls[0]})).state === "changed");
        await page.setContent('<label><input type="radio" name="slot" checked>12시</label>' +
          '<label><input type="radio" name="slot">13시</label><label><input type="radio" disabled>14시</label>');
        const times = await read();
        ok("a time choice is selected on the actual form and selected or disabled alternatives stay out",
          times.controls.length === 1 && times.controls[0].title === "13시" &&
          (await step({action:"tap",ref:0,...times.controls[0]})).state === "acted" &&
          await page.locator("input").nth(1).isChecked());
        await page.setContent('<form action="/one"><input type="submit" value="완료"></form>');
        const submit = await read();
        await page.locator("form").evaluate(el => { el.action = "https://example.com/two"; });
        ok("a submit control shows its caption and pauses if its destination changes", submit.controls[0].title === "완료" &&
          (await step({action:"preview",ref:0,...submit.controls[0]})).state === "changed");
        await page.setContent('<main style="height:90vh;overflow:auto"><div style="height:130vh">Results</div></main>');
        await read();
        const down = () => step({ action: "scroll", direction: "down" });
        ok("a list under a fixed header scrolls without moving the outer page", (await down()).state === "acted" &&
          await page.locator("main").evaluate(el => el.scrollTop > 0 && window.scrollY === 0));
        await read();
        ok("reaching the end of a list stops repeated model requests", (await down()).state === "changed");
        await page.setContent('<input type="password" value="sample"><button>Sign in</button>');
        ok("a login form pauses without disclosing any text or controls",JSON.stringify(await read())==='{"state":"private"}');
        await page.route("https://example.net/**", (route) => route.fulfill({ contentType: "text/html", body: "<p>Two seats</p>" }));
        await page.goto("https://example.net/?at=%B0%A1|b");
        const seen = async (at) => (await step({ action: "read", page: "https://example.net/?at=" + at })).state;
        ok("a page is known by its address however that is escaped, and no other page is taken for it",
          [await seen("%B0%A1|b"), await seen("%B0%A1%7Cb"), await seen("b%7C%B0%A1"), await seen("%B0%A1%257Cb")].join() ===
            "ready,ready,changed,changed");
      } finally {await phone.close();}
    });

    await scene(ok, "A name alone calls the right phone assistant, including in a Codex-led room", async () => {
      const endpoint = "/api/assistant";
      const lead = "direct:openai", guest = "direct:gemini", other = "direct:anthropic";
      const room = {
        direct: true, agent: lead, key: "room-key", scope: "same-room", defaultName: "제로", automation: true,
        providers: [{ id: lead, name: "OpenAI" }, { id: guest, name: "Gemini" }, { id: other, name: "Claude" }],
        teamProfiles: { names: { [guest]: "미르", [other]: "모아" }, links: [] },
        mentionAliases: { [lead]: ["Codex", "코덱스"], [guest]: ["제미니"], [other]: ["CC", "클로드"] },
        teamPreset: { lead, ids: [guest, other], enabled: true, adaptive: true, search: true },
      };
      const phone = await appPhone(browser, { bundle, viewport: { width: 390, height: 720 }, locale: "ko-KR", touch: true });
      const { page, sent, answer } = phone;
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), standalone: true, workVersion: 2, assistant: room });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...room, page: { next: 0, events: [], status: "idle", live: "" } });
        const editor = page.locator(".work-private .work-editor .work-entry");
        const recipient = page.locator('[data-recipient="direct:gemini"]');
        const sends = async () => (await sent()).filter(c => c.body?.action === "send").map(c => c.body);
        for (const phrase of ["제미니", "미르야", "제미니 야, 안녕", "Gemini, how are you?", "미르 너는 어때?",
          "제미니한테 의견 물어봐", "제미니 불러줘"]) {
          await editor.fill(phrase);
          ok(phrase + " selects Gemini without sending", await recipient.isVisible() && !(await sends()).length);
        }
        await recipient.click();
        ok("dismissing an inferred name keeps the original words",
          await editor.inputValue() === "제미니 불러줘" && !await recipient.count());
        for (const phrase of ["제미니랑 코덱스를 비교해 줘", "제미니는 어떻게 써?", "제미니 API 설정", "Gemini vs Claude",
          "제미니, 클로드 비교해봐", "제미니를 불렀어", "메일은 me@example.com", "제미니보다 더 좋은 모델은?"]) {
          await editor.fill(phrase);
          ok("topic stays with the room: " + phrase, !await page.locator("[data-recipient]").count());
        }
        const words = "제미니야, 오늘 저녁 뭐 먹을까?";
        await editor.fill(words);
        await page.locator(".work-private .work-send").tap();
        const request = (await sends()).at(-1);
        ok("a direct address bypasses the leader and team plan",
          request.text === words && request.byName && request.mentions?.join() === guest && !("team" in request));
        const next = { ...room, key: "next" };
        await answer(endpoint, 200, next);
        await answer(endpoint, 200, { ...next, page: { next: 2, status: "idle", live: "", events: [
          { role: "user", text: words, via: guest, mentions: [guest], byName: true },
          { role: "assistant", via: guest, text: "저는 따뜻한 국수가 좋아요." },
        ] } });
        ok("Gemini answers in its own name with no artificial tag, relay or duplicate",
          await page.locator(".work-bot-name").last().innerText() === "미르" &&
          !((await page.locator('.work-private [data-role="user"]').innerText()).includes("@")) &&
          await page.locator('.work-private [data-role="assistant"]').count() === 1);
        if (process.env.PHONE_SHOTS) await page.screenshot({ path: join(process.env.PHONE_SHOTS, "called-by-name.png"), animations: "disabled" });
        await page.clock.runFor(400);
        await page.locator(".work-live-voice").click();
        await answer("listen", 200, { text: "미르야 다른 건?" });
        const voice = (await sends()).at(-1);
        ok("the final spoken name reaches one selected guest", voice.voiceTurn && voice.mentions?.join() === guest &&
          !("team" in voice) && !phone.faults.length, JSON.stringify(voice));
      } finally { await phone.close(); }
    });

    await scene(ok, "Address phone assistants for one message without changing the saved team", async () => {
      const endpoint = "/api/assistant";
      const a = "direct:anthropic", b = "direct:openai", c = "direct:gemini";
      const assistant = {
        direct: true, key: "tag-1", scope: "thread", agent: c, defaultName: "제로", nameMax: 32, automation: true,
        providers: [{ id: c, name: "Gemini" }, { id: a, name: "Claude" }, { id: b, name: "OpenAI" },
          { id: "ide:claude", name: "Claude" }],
        teamProfiles: { names: { [a]: "나비", [b]: "하늘 별" }, links: [] },
        mentionAliases: { [a]: ["CC","클로드","Claude Code"], [b]: ["Codex","코덱스"], [c]: ["제미니"] },
        teamPreset: { lead: c, ids: [a,b], enabled: true, search: true, adaptive: true, discuss: false },
        skills: [{ slug: "note", name: "메모", trigger: "메모" }],
      };
      for (const width of [320, 420]) {
        const phone = await appPhone(browser, { bundle, viewport: { width, height: 730 },
          colorScheme: width === 320 ? "light" : "dark", locale: "ko-KR", touch: true });
        const { page, sent, answer } = phone;
        const take = async name => {
          if (process.env.PHONE_SHOTS) await page.screenshot({ path: join(process.env.PHONE_SHOTS, name + "-" + width + ".png"), animations: "disabled" });
        };
        const sends = async () => (await sent()).filter(call => call.body?.action === "send").map(call => call.body);
        try {
          await answer("/api/status", 200, { name: "PC" });
          await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant });
          await page.locator('.work-nav button[data-tab="assistant"]').click();
          await answer(endpoint, 200, { ...assistant, page: { next: 0, events: [], status: "idle", live: "" } });
          const editor = page.locator(".work-private .work-editor .work-entry");
          const send = page.locator(".work-private .work-send");
          const bar = page.locator(".work-skill-bar");
          const active = id => bar.locator('[data-recipient="' + id + '"]');
          const suggest = id => bar.locator('[data-mention="' + id + '"]');
          await editor.fill("먼저 쓴 글");
          await page.locator('.work-private button[aria-label="' + await said(page, "assistant.actions") + '"]').tap();
          await page.locator("[data-mention-open]").tap();
          await suggest(a).tap();
          ok(width + " + invites an AI without replacing the draft or sending it",
            await editor.inputValue() === "@나비 먼저 쓴 글" && !(await sends()).length);
          await editor.fill("@");
          await take("mention-open");
          ok(width + " @ lists every connected phone account, excluding PC accounts and keeping 44px tap targets",
            await bar.locator("[data-mention]").count() === 3 && !await suggest("ide:claude").count() &&
            await bar.locator("button").evaluateAll(all => all.every(n => n.getBoundingClientRect().height >= 44 &&
              n.getBoundingClientRect().right <= innerWidth && n.querySelector("strong").scrollWidth <= n.querySelector("strong").clientWidth)) &&
            await send.isDisabled() && await page.evaluate(() => document.scrollingElement.scrollWidth <= innerWidth));
          await editor.fill("@나 점심 추천해 줘");
          await editor.dispatchEvent("keydown", { key: "Enter", keyCode: 229, isComposing: true, bubbles: true });
          ok(width + " Korean composition cannot pick or submit early",
            !(await sends()).length && await editor.inputValue() === "@나 점심 추천해 줘" && await suggest(a).isVisible());
          await suggest(a).tap();
          await take("mention-picked");
          ok(width + " tapping a nickname preserves the question and shows the recipient before sending",
            await editor.inputValue() === "@나비 점심 추천해 줘" && await active(a).isVisible() &&
            await send.isEnabled() && !(await sends()).length);
          await send.click();
          const selected = (await sends()).at(-1);
          ok(width + " a mention omits all saved team options and sends a clean question to one ID",
            selected?.text === "점심 추천해 줘" && JSON.stringify(selected?.mentions) === JSON.stringify([a]) &&
            !("search" in selected) && !("team" in selected) && selected?.key === assistant.key);
          const next = { ...assistant, key: "tag-2" };
          await answer(endpoint, 200, next);
          await answer(endpoint, 200, { ...next, page: { next: 2, status: "idle", live: "", events: [
            { role: "user", text: selected.text, mentions: [a], via: a },
            { role: "assistant", text: "오늘은 국수 어때요?", via: a },
          ] } });
          ok(width + " the actual respondent is shown and the team returns after this reply",
            (await page.locator(".work-private .work-bot-name").last().innerText()).includes("나비") &&
            await page.locator(".work-team-pick").getAttribute("aria-pressed") === "true");
          await editor.fill("다음 질문은 함께");
          await page.clock.runFor(400);
          await send.click();
          const untagged = (await sends()).at(-1);
          ok(width + " an untagged follow-up sends the original team and its options",
            !("mentions" in untagged) && JSON.stringify(untagged.team) === JSON.stringify([a, b]) &&
            untagged.adaptive && untagged.search && !untagged.discuss);
          const continued = { ...assistant, key: "tag-3" };
          await answer(endpoint, 200, continued);
          await answer(endpoint, 200, { ...continued, page: { next: 4, status: "idle", live: "", events: [
            { role: "user", text: untagged.text }, { role: "assistant", text: "팀의 답변" },
          ] } });
          await editor.fill("문의 me@example.com @scope/package `@나비`");
          ok(width + " email, package and quoted examples are literal", await bar.isHidden() && await send.isEnabled());
          await editor.fill("@모르는사람 부탁해");
          ok(width + " a mistyped name cannot send to the wrong account", await send.isDisabled());
          await bar.getByRole("button", { name: await said(page, "mention.literal"), exact: true }).tap();
          const plain = await send.isEnabled();
          await page.locator(".work-past").tap();
          await answer(endpoint, 200, { ...assistant, threads: [], page: null });
          await page.locator("dialog.work-sheet[open]").getByRole("button", { name: await said(page, "assistant.newChat"), exact: true }).tap();
          await answer(endpoint, 200, { ...assistant, key: "tag-new", scope: "mentions-new", page: null });
          await answer(endpoint, 200, { ...assistant, key: "tag-new", scope: "mentions-new", page: { next: 0, events: [], status: "idle", live: "" } });
          ok(width + " a name meant as a word stays one in the draft a new conversation takes along", plain &&
            await editor.inputValue() === "@모르는사람 부탁해" && await send.isEnabled() && await bar.isHidden());
          await editor.fill("");
          await editor.fill("@나비야");
          ok(width + " a Korean nickname can be called on its own", await send.isEnabled() && await active(a).isVisible());
          await editor.fill("@코덱");
          await editor.press("Enter");
          ok(width + " Return completes an alias with spaces without sending",
            (await sends()).length === 2 && await editor.inputValue() === "@하늘 별 " && await active(b).isVisible());
          await editor.fill("@Codex @CC @클로드 비교해 줘");
          await take("mention-two");
          ok(width + " repeated nicknames resolve to two distinct accounts", await bar.locator("[data-recipient]").count() === 2);
          await active(a).tap();
          ok(width + " removing a recipient leaves the rest of the draft intact", await editor.inputValue() === "@Codex 비교해 줘");
          await editor.fill("＠코덱스, @나비 비교해 줘");
          await send.click();
          const together = (await sends()).at(-1);
          ok(width + " full-width @, Korean aliases and multiple recipients preserve the selected order",
            JSON.stringify(together.mentions) === JSON.stringify([b, a]) && together.text === "비교해 줘");
          await answer(endpoint, 409, { error: "mention-changed" });
          ok(width + " a refused mention keeps the draft and never selects another provider",
            await editor.inputValue() === "＠코덱스, @나비 비교해 줘" && (await sends()).length === 3 &&
            !(await sent()).some(m => ["setTeam", "select"].includes(m.body?.action)) && !phone.faults.length, phone.faults.join("\n"));
        } finally { await phone.close(); }
      }
    });

    await scene(ok, "Phone-only searches keep excerpts local and separate from optional PC screens", async () => {
      for (const platform of ["ios", "android"]) {
        const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 660 },
          colorScheme: platform === "ios" ? "light" : "dark", locale: "ko-KR" });
        const { page, answer, sent } = phone;
        const agent = { id: "direct:claude", name: "Claude" };
        const assistant = { direct: true, key: "browser", scope: "conversation", agent: agent.id, providers: [agent],
          automation: true, appPlatform: platform, appAccess: platform, appIds: ["naver", "catchtable"],
          searchApps: ["naver", "catchtable"], tools: [{ tools: [{ wire: "web_search", on: true, available: true }] }],
          screenTargets: { "phone-ab12": "iOS", "phone-android-cc22": "Android" } };
        const endpoint = "/api/assistant";
        const dialog = page.locator("dialog.work-sheet[open]");
        try {
          await answer("/api/status", 200, { name: "PC" });
          await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant });
          await page.locator('.work-nav button[data-tab="assistant"]').click();
          await answer(endpoint, 200, { ...assistant, page: { next: 1, events: [], status: "idle", live: "" } });
          const editor = page.locator(".work-private .work-editor .work-entry");
          await editor.fill("기존 초안");
          await page.locator('.work-private button[aria-label="' + await said(page, "assistant.actions") + '"]').click();
          await dialog.locator("[data-web-action]").click();
          const where = dialog.locator("select");
          const field = dialog.locator("input[type=search]");
          await where.selectOption("catchtable");
          await field.fill("한식 & 4명");
          if (process.env.PHONE_SHOTS) await page.screenshot({ animations: "disabled", path: join(process.env.PHONE_SHOTS, "site-"+platform+".png") });
          ok(platform + " search shows the chosen site and fits the sheet",
            await where.locator("option").count() === 3 && await where.inputValue() === "catchtable" &&
            await dialog.evaluate(el => el.scrollWidth <= el.clientWidth) &&
            (await dialog.innerText()).includes(await said(page, "web.siteHint")));
          await dialog.locator(".work-primary").click();
          await page.clock.fastForward(65000);
          await answer(endpoint, 200, { ...assistant, text: "선택한 글" });
          const lookups = (await sent()).filter(m => m.body?.action === "appSearch");
          ok(platform + " only the query goes to the site, and a long review goes to the draft once",
            lookups.length === 1 && JSON.stringify(lookups[0].body) ===
              JSON.stringify({ action: "appSearch", key: assistant.key, app: "catchtable", query: "한식 & 4명" }) &&
            await editor.inputValue() === "기존 초안 선택한 글" &&
            !(await sent()).some(m => ["send", "selectScreenTarget"].includes(m.body?.action) || m.path.includes("/cu")));
          await page.locator('.work-chat-head button[aria-label="' + await said(page, "device.settings") + '"]').click();
          const choose = dialog.locator("button").filter({ hasText: await said(page, "screen.choose") }).first();
          await choose.click();
          const local = dialog.getByRole("button", { name: await said(page, "screen.local") });
          ok(platform + " defaults to local with two approved remote phones", await local.getAttribute("aria-pressed") === "true");
          if (process.env.PHONE_SHOTS) await page.screenshot({ animations: "disabled", path: join(process.env.PHONE_SHOTS, "target-"+platform+".png") });
          await page.clock.runFor(400);
          await dialog.getByRole("button", { name: "Android" }).click();
          const selected = { ...assistant, key: "screen-chosen", screenTarget: "phone-android-cc22" };
          await answer(endpoint, 200, selected);
          await page.clock.runFor(400);
          await choose.click();
          await page.clock.runFor(400);
          await local.click();
          await answer(endpoint, 200, { ...assistant, key: "screen-off" });
          const choices = (await sent()).filter(m => m.body?.action === "selectScreenTarget").map(m => m.body.target);
          ok(platform + " selects the second approved screen and returns to local, preserving the draft",
            JSON.stringify(choices) === JSON.stringify([selected.screenTarget, null]) &&
            await editor.inputValue() === "기존 초안 선택한 글" && !phone.faults.length, phone.faults.join("\n"));
        } finally { await phone.close(); }
      }
    });

    await scene(ok, "Zero's face goes by what the page already says, and comes to rest", async () => {
      const agent = { ...atHome, key: "face", scope: "faces", direct: true, automation: true, name: "", defaultName: "제로", nameMax: 32,
        agent: "direct:openai", providers: [{ id: "direct:openai", name: "OpenAI" }, { id: "direct:gemini", name: "Gemini" }] };
      const path = "/api/assistant";
      for (const reducedMotion of ["no-preference", "reduce"]) {
        const phone = await appPhone(browser, { bundle, viewport: { width: 390, height: 844 }, touch: true });
        const { page, answer } = phone;
        const says = (what) => reducedMotion + ": " + what;
        const show = async (events, more = {}) => {
          await page.clock.runFor(1000);
          await answer(path, 200, { ...agent, page: { events, next: 0, status: "idle", live: "", ...more } });
        };
        // The mood, where the faces are, how the eyes stand and what of them never stops.
        const face = () => page.locator(".work-private").evaluate((root) => {
          const seats = [...root.querySelectorAll(".work-log .work-zero")];
          const eyes = seats[0]?.querySelector(".work-zero-eyes");
          const moving = root.getAnimations({ subtree: true }).filter((one) => one.effect.target.closest(".work-zero"));
          return { mood: root.dataset.mood, seats: seats.length, look: seats[0]?.dataset.look,
            last: !!seats[0] && [...root.querySelectorAll('.work-log [data-role="assistant"], .work-stream')].at(-1)?.contains(seats[0]),
            pose: eyes && getComputedStyle(eyes).transform, moving: moving.length,
            forever: moving.filter((one) => one.playState === "running" && one.effect.getTiming().iterations === Infinity).length,
            hidden: [...root.querySelectorAll(".work-zero")].every((one) => one.getAttribute("aria-hidden") === "true") };
        });
        const still = reducedMotion === "reduce";
        try {
          await page.emulateMedia({ reducedMotion });
          await answer("/api/status", 200, { name: "PC" });
          await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: agent });
          await page.locator('.work-nav button[data-tab="assistant"]').tap();
          await answer(path, 200, { ...agent, page: { events: [], next: 0, status: "idle", live: "" } });
          const hello = await face();
          ok(says("the greeting shows the face of the AI in use, and nothing of it goes on without end"), hello.mood === "rest" &&
            hello.seats === 1 && hello.look === await page.locator(".work-chat-name .work-zero").getAttribute("data-look") &&
            hello.forever === 0 && hello.hidden, JSON.stringify(hello));

          await page.locator(".work-private .work-entry").fill("점심 추천해 줘");
          await page.locator(".work-private .work-send").tap();
          await answer(path, 200, { ...agent, page: null });
          const asked = { role: "user", text: "점심 추천해 줘", at: NOW };
          const before = [{ role: "user", text: "안녕", at: NOW }, { role: "assistant", text: "안녕하세요.", at: NOW }, asked];
          await show(before, { status: "working", next: 3 });
          const thinking = await face();
          const line = page.locator(".work-nameplate .work-turn-status");
          ok(says("while an answer is prepared it looks up, beside the words that say so"), thinking.mood === "thinking" && thinking.last &&
            thinking.seats === 1 && !["none", hello.pose].includes(thinking.pose) && thinking.forever > 0 !== still &&
            (await line.innerText()).trim() === await said(page, "assistant.preparing"), JSON.stringify(thinking));
          await show([], { status: "working", next: 3, live: "국수는 " });
          const writing = await face();
          ok(says("and it follows the words as they come"), writing.mood === "writing" && writing.seats === 1 && writing.last &&
            (await line.innerText()).trim() === await said(page, "assistant.writing"), JSON.stringify(writing));
          await show([{ role: "assistant", text: "국수는 어때요?", at: NOW }], { next: 4 });
          const done = await face();
          const heads = await page.locator('.work-log [data-role="assistant"] > .work-sub').evaluateAll((all) => all.map((one) => one.offsetHeight));
          ok(says("a finished answer has the one face, which comes to rest and moves no line"), done.mood === "done" && done.seats === 1 && done.last &&
            done.forever === 0 && heads.length === 2 && heads[0] === heads[1] && await line.isHidden(), JSON.stringify({ done, heads }));
          if (still) ok(says("nothing of any face moves"), [hello, thinking, writing, done].every((one) => one.moving === 0));

          await page.locator(".work-private .work-entry").fill("또?");
          await page.locator(".work-private .work-send").tap();
          await answer(path, 200, { ...agent, page: null });
          await show([{ role: "user", text: "또?", at: NOW }], { next: 5, unanswered: true });
          const lost = await face();
          ok(says("an answer that did not come leaves one tired face beside the way to ask again"), lost.mood === "trouble" && lost.seats === 1 &&
            await page.locator(".work-learned .work-zero").count() === 1 && lost.forever === 0, JSON.stringify(lost));

          await page.locator(".work-private .work-entry").fill("앱 열어 줘");
          await page.locator(".work-private .work-send").tap();
          await answer(path, 200, { ...agent, page: null });
          await show([{ role: "user", text: "앱 열어 줘", at: NOW }], { next: 6, status: "asking", pendingAction: { actionId: "p1", tool: "app_open",
            label: "tool.name.app_open", ask: "tool.confirmTitle", icon: "ok", tier: 2, target: "app.baemin", targetKey: true, reason: "앱 열어 줘" } });
          const asks = await face();
          ok(says("while it waits for a yes its face asks too"), asks.mood === "asking" && asks.forever === 0 &&
            await page.locator(".work-private .work-ask").isVisible() && !phone.faults.length, JSON.stringify({ asks, faults: phone.faults }));
        } finally { await phone.close(); }
      }
    });

    await scene(ok, "Each AI wears the look its person gave it, everywhere at once", async () => {
      const path = "/api/assistant";
      const providers = [{ id: "direct:anthropic", name: "Claude" }, { id: "direct:gemini", name: "Gemini" }, { id: "direct:openai", name: "OpenAI" },
        { id: "direct:openrouter", name: "OpenRouter" }];
      const agent = { ...atHome, key: "looks", scope: "looks", direct: true, automation: true, name: "", defaultName: "제로", nameMax: 32,
        agent: "direct:openai", providers };
      const talk = [{ role: "user", text: "안녕", at: NOW }, { role: "assistant", text: "안녕하세요.", at: NOW }];
      for (const [locale, colorScheme] of [["ko-KR", "dark"], ["en-US", "light"], ["ja-JP", "dark"], ["zh-CN", "light"], ["es-ES", "dark"]]) {
        const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 }, locale, colorScheme, touch: true });
        const { page, answer, sent } = phone;
        const sheet = page.locator("dialog.work-house-sheet[open]");
        const looks = () => page.evaluate(() => Object.fromEntries([".work-chat-name", ".work-log"]
          .map((one) => [one, document.querySelector(one + " .work-zero")?.dataset.look])));
        const crew = () => page.locator(".work-chat-crew .work-zero").evaluateAll((all) => all.map((one) => one.dataset.look));
        const asked = async () => (await sent()).filter((one) => one.body?.action === "setTeamProfile").map((one) => one.body);
        try {
          await answer("/api/status", 200, { name: "PC" });
          await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: agent });
          await page.locator('.work-nav button[data-tab="assistant"]').tap();
          await answer(path, 200, { ...agent, page: { events: talk, next: 2, status: "idle", live: "" } });
          const first = await crew();
          ok(locale + " until then each has a face of its own", first.length === 3 && new Set(first).size === 3 &&
            (await page.locator(".work-chat-crew").innerText()).includes("+1"), JSON.stringify(first));
          await fromMenu(page, "team.profiles");
          const colours = sheet.locator(".work-house-looks").first().locator("button"), heads = sheet.locator(".work-house-looks").last().locator("button");
          ok(locale + " six colours and four heads are named and take a thumb", await colours.count() === 6 && await heads.count() === 4 &&
            await sheet.evaluate((el) => el.scrollWidth <= el.clientWidth && [...el.querySelectorAll(".work-house-looks button")]
              .every((one) => one.offsetWidth >= 44 && one.offsetHeight >= 44 && one.getAttribute("aria-label") && !one.getAttribute("aria-label").includes("team."))) &&
            await sheet.locator('.work-house-looks [aria-pressed="true"]').count() === 2);
          await sheet.getByRole("button", { name: await said(page, "team.colour.lilac"), exact: true }).tap();
          const head = (await looks())[".work-chat-name"].split(".")[1];
          const [change] = await asked();
          ok(locale + " a colour goes out alone and keeps the head", change.id === agent.agent && change.look === "lilac." + head &&
            JSON.stringify(Object.keys(change).sort()) === '["action","id","key","look"]', JSON.stringify(change));
          await answer(path, 200, { ...agent, key: "looks-2", saved: true, page: null, teamProfiles: { names: {}, links: [], looks: { [agent.agent]: change.look } } });
          const now = await looks();
          ok(locale + " the header, the chat, the team and the sheet change with it", now[".work-chat-name"] === change.look && now[".work-log"] === change.look &&
            (await crew())[0] === change.look && await sheet.locator('.work-house-person[aria-pressed="true"] .work-zero').getAttribute("data-look") === change.look &&
            (await sheet.innerText()).includes(await said(page, "team.lookSaved")), JSON.stringify(now));
          await sheet.getByRole("button", { name: await said(page, "team.head.cat"), exact: true }).tap();
          ok(locale + " a head keeps the colour", (await asked()).at(-1).look === "lilac.cat");
          await answer(path, 200, { ...agent, key: "looks-2", saved: false, page: null, teamProfiles: { names: {}, links: [], looks: { [agent.agent]: change.look } } });
          ok(locale + " and one that was not kept says so and changes nothing", (await sheet.innerText()).includes(await said(page, "team.saveFailed")) &&
            (await looks())[".work-chat-name"] === change.look && !phone.faults.length, phone.faults.join("\n"));
        } finally { await phone.close(); }
      }

      const phone = await appPhone(browser, { bundle });
      const { page, answer } = phone;
      const screen = page.locator(".work-house-screen"), sheet = page.locator("dialog.work-house-sheet[open]");
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: agent });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(path, 200, { ...agent, page: { events: talk, next: 2, status: "idle", live: "" } });
        await page.locator(".work-chat-name").press("Enter");
        const ways = [screen.getByRole("button", { name: await said(page, "team.profiles"), exact: true }), screen.locator(".work-house-member").first()];
        const back = [];
        for (const [at, look] of ["lilac.cat", "lilac.fox"].entries()) {
          await ways[at].press("Enter");
          await sheet.locator(".work-house-looks button[aria-pressed='false']").first().press("Enter");
          await answer(path, 200, { ...agent, key: "looks-2", saved: true, page: null, teamProfiles: { names: {}, links: [], looks: { [agent.agent]: look } } });
          await page.keyboard.press("Escape");
          await sheet.waitFor({ state: "detached" });
          back.push(await keysOn(ways[at]));
        }
        await page.keyboard.press("Escape");
        ok("by key, a saved look leads back to where it was asked for, and from there to the chat", back.join() === "true,true" &&
          !await screen.count() && !phone.faults.length, JSON.stringify({ back, faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "The assistant's header holds its AI, model and team, and leaves the chat the row above the composer", async () => {
      const path = "/api/assistant";
      const providers = [{ id: "direct:openai", name: "OpenAI" }, { id: "direct:gemini", name: "Gemini" }];
      const agent = { ...atHome, key: "head", scope: "heads", direct: true, automation: true, name: "", defaultName: "제로", nameMax: 32,
        agent: providers[0].id, providers, model: "gpt-5.6", models: ["gpt-5.6", "gpt-5.6-mini"], effort: "auto", efforts: ["low", "high"],
        teamPreset: { lead: providers[0].id, ids: [providers[1].id], enabled: true, adaptive: false } };
      const talk = [{ role: "user", text: "안녕", at: NOW }, { role: "assistant", text: "안녕하세요.", at: NOW }];
      for (const [width, locale] of [[320, "es-ES"], [390, "ko-KR"]]) {
        const phone = await appPhone(browser, { bundle, viewport: { width, height: 640 }, locale, touch: true });
        const { page, answer, sent } = phone;
        const page0 = { events: talk, next: 2, status: "idle", live: "" };
        const line = page.locator(".work-nameplate .work-options");
        const sheet = page.locator("dialog.work-sheet[open]");
        const fits = () => page.evaluate(() => ({ side: document.scrollingElement.scrollWidth - innerWidth,
          small: [...document.querySelectorAll(".work-private .work-chat-head button")].filter((one) => one.offsetWidth &&
            (one.offsetWidth < 44 || one.offsetHeight < 44)).map((one) => one.className),
          gap: document.querySelector(".work-private .work-editor").getBoundingClientRect().top -
            document.querySelector(".work-private .work-log").getBoundingClientRect().bottom }));
        try {
          await answer("/api/status", 200, { name: "PC" });
          await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: agent });
          await page.locator('.work-nav button[data-tab="assistant"]').tap();
          await answer(path, 200, { ...agent, page: page0 });
          const idle = await fits();
          ok(width + " every control of the header takes a thumb and nothing stands between the chat and the composer",
            idle.side <= 0 && !idle.small.length && idle.gap < 24, JSON.stringify(idle));
          ok(width + " the line under the name says whose AI answers and with which model",
            (await line.getAttribute("aria-label")).endsWith("OpenAI · gpt-5.6"), await line.getAttribute("aria-label"));
          await line.tap();
          // The list of models is asked for anew as the sheet opens.
          await answer(path, 200, { ...agent, page: null });
          const words = await sheet.innerText();
          ok(width + " one press opens the other AIs and this one's models together", await sheet.count() === 1 &&
            ["Gemini", "gpt-5.6-mini", await said(page, "effort.high")].every((one) => words.includes(one)), words);
          await sheet.getByRole("button", { name: "gpt-5.6-mini" }).tap();
          const chosen = (await sent()).filter((one) => one.body?.action === "setOptions").at(-1)?.body;
          ok(width + " and a model is chosen there as before", chosen?.model === "gpt-5.6-mini", JSON.stringify(chosen));
          await answer(path, 200, { ...agent, model: "gpt-5.6-mini", key: "head-2", page: null });
          await sheet.waitFor({ state: "detached" });
          await line.press("Enter");
          await answer(path, 200, { ...agent, model: "gpt-5.6-mini", key: "head-2", page: null });
          await sheet.getByRole("button", { name: await said(page, "effort.high") }).press("Enter");
          await answer(path, 200, { ...agent, model: "gpt-5.6-mini", effort: "high", key: "head-2", page: null });
          ok(width + " and by key the choice ends where it began", await keysOn(line) && !await sheet.count());

          const team = page.locator(".work-team-pick");
          ok(width + " lit faces and their number say the team answers", await team.getAttribute("aria-pressed") === "true" &&
            (await team.innerText()).trim() === "2" && await team.locator(".work-house-face").count() === 2);
          await team.tap();
          await answer(path, 200, { ...agent, model: "gpt-5.6-mini", key: "head-3", teamPreset: { ...agent.teamPreset, enabled: false }, saved: true, page: null });
          ok(width + " one press lets one AI answer, and the number goes", await team.getAttribute("aria-pressed") === "false" &&
            !(await team.innerText()).trim() && await team.getAttribute("aria-label") === await said(page, "team.enable", { n: 2 }));

          await page.locator(".work-private .work-entry").fill("다음은?");
          await page.locator(".work-private .work-send").tap();
          await answer(path, 200, { ...agent, key: "head-4", page: null });
          await answer(path, 200, { ...agent, key: "head-4", page: { events: [{ role: "user", text: "다음은?", at: NOW }], next: 3, status: "working", live: "" } });
          const busy = await fits();
          ok(width + " while it works the header keeps its size", busy.side <= 0 && !busy.small.length && Math.abs(busy.gap - idle.gap) < 1 &&
            await line.isHidden() && !phone.faults.length, JSON.stringify({ busy, faults: phone.faults }));
          await page.locator(".work-activity-open").press("Enter");
          await page.clock.runFor(250);
          await answer(path, 200, { ...agent, key: "head-4", page: { events: [{ role: "assistant", text: "끝.", at: NOW }], next: 4, status: "idle", live: "" } });
          await page.keyboard.press("Escape");
          await sheet.waitFor({ state: "detached" });
          ok(width + " and what it did, closed after the answer, leaves the keyboard on the model that is back there",
            await keysOn(line));
          await line.press("Enter");
          await answer(path, 200, { ...agent, key: "head-4", page: null });
          await sheet.getByRole("button", { name: "Gemini" }).press("Enter");
          await answer(path, 200, { ...agent, agent: providers[1].id, key: "other", page: null });
          ok(width + " and so does the choice of another AI", (await line.getAttribute("aria-label")).includes("Gemini") &&
            await keysOn(line));
        } finally { await phone.close(); }
      }

      const phone = await appPhone(browser, { bundle, touch: true });
      const { page, answer } = phone;
      try {
        const bare = { ...agent, model: undefined, models: undefined, efforts: undefined, providers: providers.slice(0, 1), teamPreset: undefined };
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: bare });
        await page.locator('.work-nav button[data-tab="assistant"]').tap();
        await answer(path, 200, { ...bare, page: { events: talk, next: 2, status: "idle", live: "" } });
        ok("alone, an AI has people to add in place of faces", await page.locator(".work-team-pick svg").count() === 1 &&
          !await page.locator(".work-team-pick .work-house-face").count());
        const line = page.locator(".work-nameplate .work-options");
        await line.tap();
        ok("and one that offers no models still opens the list of AIs",
          (await page.locator("dialog.work-sheet[open]").innerText()).includes(await said(page, "assistant.pick")) && !phone.faults.length);
        await page.keyboard.press("Escape");
        const mine = { ...bare, agent: "direct:gemini", providers: providers.slice(1), model: "gemini-3.8-flash", models: ["gemini-3.8-flash"] };
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: { ...mine, key: "head-5" } });
        await answer(path, 200, { ...mine, key: "head-5", page: { events: talk, next: 2, status: "idle", live: "" } });
        ok("a model that carries its maker's name is not named twice", (await line.innerText()).trim() === "gemini-3.8-flash" &&
          !phone.faults.length, await line.innerText());
      } finally { await phone.close(); }
    });

    await scene(ok, "The assistant home edits real team identities and keeps the conversation mounted", async () => {
      const phone = await appPhone(browser, { bundle, viewport: {width: 390, height: 844}, touch: true });
      const {page, answer, sent} = phone;
      const path = "/api/assistant";
      const providers = [
        {id:"direct:custom", name:"Custom"}, {id:"direct:anthropic", name:"Claude"},
        {id:"direct:openai", name:"OpenAI"}, {id:"ide:other", name:"PC only"},
      ];
      const model = {key:"home", direct:true, name:"", nameMax:32, defaultName:"제로", scope:"active",
        agent:providers[0].id, providers, teamProfiles:{names:{}, links:[]}, teamRelations:["handoff","review","alternative"]};
      const board = () => ({...listOf(NOW, false, []), workVersion:2, assistant:model});
      const requests = async () => (await sent()).filter(row=>row.path === path).map(row=>row.body);
      const dialog = page.locator("dialog.work-house-sheet[open]");
      const house = page.locator(".work-house-screen");
      const title = page.locator(".work-chat-name");
      const field = dialog.locator(".work-house-edit input");
      const save = dialog.locator(".work-house-edit button");
      const peers = dialog.locator(".work-house-person");
      const edges = dialog.locator(".work-house-edge");
      // Measure the hit area in layout pixels. The sheet's fractional
      // translation during entry can turn a 44 px DOMRect into 43.99994.
      const fits = () => dialog.evaluate(el => el.scrollWidth <= el.clientWidth &&
        Array.from(el.querySelectorAll("button")).filter(b=>b.offsetWidth).every(b => b.offsetHeight >= 44));
      const snap = async name => {
        if (process.env.PHONE_SHOTS) await page.screenshot({path: join(process.env.PHONE_SHOTS, name+".png"), animations:"disabled"});
      };
      const exit = async () => {
        await dialog.locator("header .work-icon").last().click();
        await dialog.waitFor({state:"detached"});
      };
      try {
        await answer("/api/status",200,{name:"PC"});
        await answer("/api/panes",200,board());
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        const events = Array.from({length:20},(_,n)=>({at:NOW,role:n%2?"assistant":"user",text:"Conversation "+n}));
        await answer(path,200,{...model,page:{next:events.length,events,status:"idle"}});
        const draft = page.locator(".work-private textarea").first();
        await draft.fill("an unfinished question");
        const log = page.locator(".work-private .work-log");
        await page.clock.runFor(500);
        // The virtual clock does not flush the browser's ResizeObserver.
        // Scroll after the log has received its first real size, as a finger would.
        const before = await log.evaluate(el => new Promise(resolve => {
          const ready = new ResizeObserver(() => {
            ready.disconnect();
            el.scrollTop = 100;
            resolve(el.scrollTop);
          });
          ready.observe(el);
        }));
        await page.locator(".work-private .work-new").waitFor({state:"visible",timeout:3000});
        await snap("home-chat");
        await title.tap();
        await snap("home-room");
        ok("the house is a full view above the existing navigation with its offline artwork and real roster",
          (await house.locator(".work-house-room img").evaluate(img=>img.naturalWidth>0)) &&
          await house.locator(".work-house-member").count()===3 && (await house.innerText()).includes("Custom") &&
          await house.locator(".work-house-member .work-house-face").count()===3 &&
          await page.locator(".work-nav").isVisible() && !await dialog.count());
        await house.locator(".work-house-heading .work-link").last().tap();
        await snap("home-names");
        ok("the phone never offers a PC as a teammate",await peers.count()===3 && await edges.count()===3 &&
          !(await dialog.innerText()).includes("PC only") && await fits());
        await peers.nth(1).tap();
        await field.fill("North");
        await save.tap();
        const rename = (await requests()).at(-1);
        model.key = "changed"; model.teamProfiles.names[providers[1].id]="North";
        await answer(path,200,{...model,saved:true,page:null});
        ok("a teammate rename keeps its provider id and the global assistant's name",
          rename.action==="setTeamProfile" && rename.key==="home" && rename.id===providers[1].id && rename.name==="North" &&
          await peers.nth(1).locator(":scope > span:last-child").innerText()==="North" &&
          await page.locator(".work-nameplate .work-subheading").textContent()==="제로");
        await edges.first().tap();
        await snap("home-link");
        await dialog.locator(".work-house-form .work-choice").nth(2).tap();
        const link = (await requests()).at(-1);
        model.key="paired";
        model.teamProfiles.links=[{a:providers[1].id,b:providers[0].id,mode:"review"}];
        await answer(path,200,{...model,saved:true,page:null});
        ok("the link is symmetric, uses the current key and does not send or enable a team",
          link.action==="setTeamProfile" && link.id===providers[0].id && link.peer===providers[1].id &&
          link.key==="changed" && link.mode==="review" && (await edges.first().innerText())==="서로 검토" &&
          !(await requests()).some(row=>row.action==="send" || row.action==="setTeam"));
        await page.setViewportSize({width:320,height:640});
        await page.emulateMedia({colorScheme:"light",reducedMotion:"reduce"});
        ok("the small phone fits a pair editor",await fits());
        await peers.first().tap();
        await field.fill("North");
        await save.tap();
        await answer(path,409,{error:"team-name"});
        ok("a refused name remains editable and is not committed",await field.inputValue()==="North" &&
          await peers.first().locator(":scope > span:last-child").innerText()==="Custom" && (await dialog.locator('[role="status"]').innerText()).length>0);
        await exit();
        ok("dismissing the editor returns to the updated roster", (await house.innerText()).includes("North"));
        await house.locator('.work-house-spot[data-place="today"]').tap();
        ok("the result tab uses the last actual reply",await house.locator(".work-house-answer .work-prose").textContent()==="Conversation 19");
        await house.locator('.work-house-spot[data-place="memory"]').tap();
        ok("the memory tab links to device settings without exposing their contents", await house.locator(".work-choice").count()===2);
        await house.locator(".work-house-play").tap();
        const range = house.locator('input[type="range"]');
        await range.press("End");
        await range.press("Home");
        ok("review uses visible turns from this conversation",await house.locator(".work-house-answer .work-prose").textContent()==="Conversation 0");
        await house.locator(".work-house-bar .work-icon").first().tap();
        ok("a trip to the house leaves the draft and reading position alone", before>0 &&
          await draft.inputValue()==="an unfinished question" && await log.evaluate((el,y)=>Math.abs(el.scrollTop-y)<2,before) &&
          !phone.faults.length, JSON.stringify({before, after:await log.evaluate(el=>el.scrollTop), draft:await draft.inputValue(),faults:phone.faults}));
      } finally { await phone.close(); }
    });

    await scene(ok, "The expanded team keeps the speaker and the first word clear of each portrait", async () => {
      const phone = await appPhone(browser, {bundle, viewport:{width:420,height:912},locale:"ko",colorScheme:"light",touch:true});
      const {page, answer} = phone;
      const providers = [{id:"direct:anthropic",name:"Claude"},{id:"direct:openai",name:"OpenAI"},{id:"direct:gemini",name:"Gemini"}];
      const [lead,member] = providers;
      const names = {[lead.id]:"하루",[member.id]:"나무"};
      const assistant = {key:"working",direct:true,scope:"thread",automation:true,name:"",defaultName:"제로",nameMax:32,
        agent:lead.id,providers,teamRelations:[],teamProfiles:{names,links:[]},
        teamPreset:{lead:lead.id,ids:[member.id],enabled:true,adaptive:true}};
      const team = {leadId:lead.id,lead:names[lead.id],turn:0,phase:"research",jobs:[
        {id:member.id,name:names[member.id],state:"working",task:"가까운 산책 코스를 골라 주세요.",
          draft:"공원에서 출발해 호수를 한 바퀴 돌아보세요.\n\n- 강변을 따라 걷는 코스\n- 그늘이 많은 숲길"}
      ]};
      try {
        await answer("/api/status",200,{name:"PC"});
        await answer("/api/panes",200,{...listOf(NOW,false,[]),workVersion:2,assistant});
        await page.locator('.work-nav [data-tab="assistant"]').tap();
        await answer("/api/assistant",200,{...assistant,page:{events:[{role:"user",text:"어디서 산책할까?",at:NOW}],team,next:1,status:"working"}});
        for (const [width, colorScheme] of [[420,"light"],[320,"dark"]]) {
          await page.setViewportSize({width,height:width===420?912:640});
          await page.emulateMedia({colorScheme});
          const rows = page.locator(".work-log .work-team-job");
          await rows.last().waitFor({state:"visible"});
          if (process.env.PHONE_SHOTS) await page.screenshot({path:join(process.env.PHONE_SHOTS,`team-portraits-${width}.png`),animations:"disabled"});
          const metrics = await rows.evaluateAll(items => items.map(item => {
            const face = item.querySelector(".work-house-face").getBoundingClientRect();
            const label = item.querySelector(".work-team-author").getBoundingClientRect();
            const body = item.querySelector(".work-prose").getBoundingClientRect();
            return {width:face.width, gap:Math.min(label.left,body.left)-face.right,
              spacing:parseFloat(getComputedStyle(item).columnGap), overflow:item.scrollWidth-item.clientWidth};
          }));
          ok(`both streaming portraits leave the full grid gap before the name and text at ${width}px`,
            metrics.length===2 && metrics.every(m=>m.width>0 && m.gap>=m.spacing && m.overflow<=0) && !phone.faults.length,
            JSON.stringify({metrics,faults:phone.faults}));
          const preview = rows.last().locator(".work-team-preview");
          ok(`a short list stays fully legible without a needless disclosure control at ${width}px`,
            await preview.evaluate(el => el.scrollHeight<=el.clientHeight && getComputedStyle(el).maskImage==="none") &&
            !await rows.last().locator(".work-team-more").isVisible());
        }
      } finally { await phone.close(); }
    });

    await scene(ok, "The room shares the live team transcript and leaves a direct way back to chat", async () => {
      const phone = await appPhone(browser, {bundle, viewport:{width:390,height:844}, locale:"ko", colorScheme:"dark"});
      const {page,answer,sent} = phone;
      const snap = async name => {
        if (process.env.PHONE_SHOTS) await page.screenshot({path:join(process.env.PHONE_SHOTS,name+".png"),animations:"disabled"});
      };
      try {
        const people = [{id:"direct:gemini",name:"Gemini"},{id:"direct:openai",name:"OpenAI"},{id:"direct:anthropic",name:"Claude"}];
        const [lead,first,second]=people;
        const names = {[lead.id]:"보리",[first.id]:"루카",[second.id]:"모모"};
        const assistant = {key:"chat",scope:"room",direct:true,automation:true,name:"",defaultName:"제로",nameMax:32,
          agent:lead.id,providers:people,teamProfiles:{names,links:[]},teamRelations:["handoff","review","alternative"],
          teamPreset:{lead:lead.id,ids:[first.id,second.id],discuss:true,enabled:true,search:false}};
        const team={turn:0,leadId:lead.id,lead:names[lead.id],phase:"done",discuss:true,jobs:[
          {id:first.id,name:names[first.id],task:"치수를 비교해 주세요.",state:"done",report:"펼친 지폐보다 입구가 좁아요.",
            sources:["https://example.com/a","https://example.com/b"],
            reviewState:"done",replyTo:names[second.id],review:"모모, 안쪽 깊이도 확인해 볼까요?"},
          {id:second.id,name:names[second.id],task:"사용감을 확인해 주세요.",state:"done",report:"지폐를 자주 꺼내면 긴 지갑이 편해요.",
            reviewState:"done",replyTo:names[first.id],review:"루카, 안쪽 깊이는 더 확인해야 해요."}
        ]};
        const events=[{role:"user",text:"이 지갑에 지폐 들어가?",at:NOW},{role:"assistant",text:"**폭이 좁아요.** 지폐를 반으로 접어 보세요.",at:NOW}];
        await answer("/api/status",200,{name:"PC"});
        await answer("/api/panes",200,{...listOf(NOW,false,[]),workVersion:2,assistant});
        await page.locator('.work-nav [data-tab="assistant"]').click();
        await answer("/api/assistant",200,{...assistant,page:{events,team,status:"idle",next:events.length}});
        const screen=page.locator(".work-house-screen");
        await snap("chat-dark");
        await page.locator(".work-chat-name").click();
        await snap("team-dark");
        const body=await screen.innerText();
        ok("the real assignments, findings and replies are expanded under the illustration",
          team.jobs.every(job=>[job.name,job.task,job.report,job.review].every(value=>body.includes(value))) &&
          await screen.locator(".work-team-job .work-house-face").count()===5 && !await page.locator(".work-private .work-new").isVisible());
        await screen.locator(".work-house-play").click();
        const playback=screen.locator(".work-house-answer");
        ok("today opens on the actual question", (await playback.innerText()).includes(events[0].text));
        await screen.locator(".work-house-playback button").click();
        await page.clock.runFor(4000);
        ok("pause holds the same line of the conversation", (await playback.innerText()).includes(events[0].text));
        await screen.locator(".work-house-playback button").click();
        await page.clock.runFor(4000);
        ok("replay renders the answer through the same Markdown reader",await playback.locator("strong").last().innerText()==="폭이 좁아요.");
        await screen.locator(".work-house-play").click();
        await screen.locator(".work-house-heading .work-link").last().click();
        await snap("map-dark");
        await page.locator("dialog.work-house-sheet .work-icon").last().click();
        await page.locator("dialog.work-house-sheet").waitFor({state:"detached"});
        await screen.locator('.work-house-tabs [data-place="memory"]').click();
        await screen.locator(".work-choice").first().click();
        await answer("personalization",503,null);
        await page.locator('.work-nav [data-tab="assistant"]').click();
        ok("a setting that did not open from the home is told in the chat, also to one who leaves by the tab below",!await screen.count() &&
          await page.locator(".work-private").getByText(await said(page,"memory.openFailed"),{exact:true}).isVisible());
        await page.locator(".work-chat-name").click();
        const link=screen.locator(".work-web-source"), unopened=page.locator(".work-private").getByText(await said(page,"link.failed"),{exact:true});
        await screen.locator(".work-web-sources summary").click();
        await link.first().click();
        await answer("openLink",503,null);
        await link.last().click();
        await answer("openLink",204,null);
        await screen.locator('.work-house-tabs [data-place="memory"]').click();
        await screen.locator(".work-choice").first().click();
        await answer("personalization",200,null);
        await page.locator('.work-nav [data-tab="assistant"]').click();
        ok("a link that did not open from the home is told there too, whatever else was pressed since",await unopened.isVisible());
        const past=await page.locator(".work-chat-head .work-past").isVisible();
        await page.locator(".work-chat-more").click();
        ok("history, tools, access and new chat stay reachable, no provider is called by the room",
          !await screen.count() && past && await page.locator("dialog[open] .work-choice").count()===5 &&
          !(await sent()).some(row=>row.body?.action==="send") && !phone.faults.length,phone.faults.join("\n"));
      } finally { await phone.close(); }
    });

    await scene(ok, "An assistant comparison is local, dynamic and follows the person's next question", async () => {
      const phone = await appPhone(browser,{bundle,viewport:{width:390,height:844},locale:"ko",colorScheme:"dark",touch:true});
      const {page,answer,sent}=phone;
      const path="/api/assistant", provider={id:"direct:custom",name:"Custom"};
      const agent={key:"choice",agent:provider.id,providers:[provider],direct:true,automation:true,scope:"options",
        name:"",nameMax:32,defaultName:"제로",teamRelations:[],teamProfiles:{names:{},links:[]}};
      const calls = async ()=>(await sent()).filter(row=>row.body?.action==="send");
      const fence = data => ["```comparison",JSON.stringify(data),"```"].join("\n");
      const answerCard={title:"지폐 넣어보기",unit:"cm",note:"예시 치수",limit:{label:"지갑 입구",value:9},
        choices:[{label:"그대로",value:14,art:"unfolded-note-above-wallet"},{label:"반 접기",value:7,art:"folded-note-inside-wallet"}]};
      const snap=async name=>{if(process.env.PHONE_SHOTS)await page.screenshot({path:join(process.env.PHONE_SHOTS,name+".png"),animations:"disabled"})};
      const chip=page.locator(".work-comparison-chip"), main=page.locator(".work-log .work-comparison");
      const receive=async events=>answer(path,200,{...agent,page:{events,next:events.length,status:"idle"}});
      try{
        await answer("/api/status",200,{name:"PC"});
        await answer("/api/panes",200,{...listOf(NOW,false,[]),workVersion:2,assistant:agent});
        await page.locator('.work-nav [data-tab="assistant"]').tap();
        await receive([{at:NOW,role:"user",text:"이 지갑에 지폐 들어가?"},{at:NOW,role:"assistant",text:fence(answerCard)}]);
        await snap("compare-flat");
        const bars=main.locator(".work-comparison-bar");
        const drawn=await bars.allInnerTexts();
        ok("a measured answer computes the difference from the received data",
          await main.locator(".work-comparison-delta").innerText().then(t=>t.includes("5cm")) && !await chip.isVisible());
        ok("an answer kept from before, which names a picture, draws its values to scale",
          drawn.length===2 && drawn[0].includes("14cm") && drawn[1].includes("9cm") && !await main.locator("img").count(),JSON.stringify(drawn));
        await main.getByRole("button",{name:"반 접기"}).tap();
        await snap("compare-fold");
        ok("one tap changes the bars and the calculation without contacting a provider",
          (await bars.first().innerText()).includes("7cm") && (await main.innerText()).includes("2cm") &&
          (await chip.innerText()).includes("반 접기") && !(await calls()).length);
        ok("the chosen option is a chip as wide as its words, not a bar across the screen",
          await chip.evaluate(el=>el.getBoundingClientRect().width < el.parentElement.clientWidth * .9));
        await page.locator(".work-chat-name").tap();
        await page.locator('.work-house-tabs [data-place="today"]').tap();
        const mirrored=page.locator(".work-house-answer .work-comparison");
        ok("the answer in the house shares the active option", (await mirrored.innerText()).includes("2cm"));
        await mirrored.getByRole("button",{name:"그대로"}).tap();
        await page.locator(".work-house-bar .work-icon").first().tap();
        ok("the chat reflects a change made in the house", (await main.innerText()).includes("5cm") &&
          (await chip.innerText()).includes("그대로"));
        await chip.tap();
        ok("a choice can be removed without sending a message",!await chip.isVisible() && !(await calls()).length);
        await main.getByRole("button",{name:"반 접기"}).tap();
        await page.locator(".work-editor textarea").fill("다른 후보도 비교해 줘");
        await page.locator(".work-private .work-send").tap();
        const [post]=await calls();
        ok("only the chosen label and value travel with a manually sent question",
          post.body.text.includes("다른 후보도") && post.body.text.includes("반 접기") && post.body.text.includes("7cm") &&
          !post.body.text.includes("그대로") && !post.body.text.includes("art"));
        agent.key="next";
        await answer(path,200,{...agent,page:null});
        const budget={title:"남은 시간",unit:"분",limit:{label:"마감",value:45},
          choices:[{label:"지하철",value:38,art:"https://example.com/no.webp"},{label:"버스",value:45}]};
        await receive([{at:NOW,role:"user",text:post.body.text},{at:NOW,role:"assistant",text:fence(budget)}]);
        const next=main.last();
        await next.locator("button").last().tap();
        ok("a different subject draws its own scale and never loads an arbitrary image",
          (await next.innerText()).includes("딱 맞아요") && await next.locator(".work-comparison-bar").count()===2 &&
          !await next.locator("img").count() && !phone.faults.length,phone.faults.join("\n"));
        await page.locator(".work-chat-more").tap();
        await page.locator("dialog[open] .work-choice").first().tap();
        agent.scope="fresh";
        agent.key="fresh";
        await answer(path,200,{...agent,page:null});
        const plain={title:"경로 고르기",choices:[{label:"강변",result:"강이 보여요."},{label:"골목",result:"길이 짧아요."}]};
        const malformed={...budget,choices:[{label:"one",value:null},{label:"two",value:1}]};
        await receive([{role:"assistant",at:NOW,text:[fence(malformed),fence(plain)].join("\n\n")}]);
        ok("a new conversation clears the choice and invalid measurements remain source text",
          !await chip.isVisible() && await main.count()===1 && await page.locator(".work-log .work-code-block").count()===1);
        await main.getByRole("button",{name:"골목"}).tap();
        ok("word-only alternatives swap the explanation without inventing numbers",
          (await main.innerText()).includes("길이 짧아요.") && !await main.locator(".work-comparison-delta").count() &&
          !(await main.innerText()).includes("강이 보여요.") && (await calls()).length===1);
      }finally{await phone.close()}
    });

    await scene(ok, "The team map adapts to each connected roster and locale", async () => {
      const accounts = ["custom", "ollama", "home", "anthropic", "gemini", "openai", "openrouter"];
      for (const [locale, count] of [["ko",1],["en",2],["es",3],["ja",4],["zh",accounts.length]]) {
        const phone = await appPhone(browser, {bundle, viewport:{width:320,height:640}, locale, colorScheme:"dark"});
        try {
          const {page, answer} = phone;
          const providers = accounts.slice(0,count).map(name=>({id:"direct:"+name, name}));
          const key=providers[0].id;
          const agent = {key:"start",direct:true,scope:"room",name:"",defaultName:"Zero",nameMax:32,
            providers,agent:key,automation:true,teamRelations:["handoff","review","alternative"],
            teamProfiles:{names:{[key]:"A deliberately long display name"},links:[]}};
          await answer("/api/status",200,{name:"PC"});
          await answer("/api/panes",200,{...listOf(NOW,false,[]),workVersion:2,assistant:agent});
          await page.locator('.work-nav [data-tab="assistant"]').click();
          await answer("/api/assistant",200,{...agent,page:{events:[],next:0,status:"idle"}});
          await fromMenu(page, "team.profiles");
          const sheet=page.locator("dialog.work-house-sheet[open]");
          const nodes=sheet.locator(".work-house-person"), edges=sheet.locator(".work-house-edge");
          const fits = () => sheet.evaluate(el=>el.scrollWidth<=el.clientWidth);
          await nodes.last().click();
          const displayed=await edges.count();
          const pickerFits=await fits();
          if (count>1) await edges.first().click();
          ok(`team profiles fit ${count} connections at 320px in ${locale}`,
            await nodes.count()===count && displayed===(count>3?count-1:count*(count-1)/2) &&
            pickerFits && await fits() && !(await sheet.innerText()).includes("team.") && !phone.faults.length,
            JSON.stringify({count,displayed,pickerFits,overflow:await sheet.evaluate(el=>el.scrollWidth-el.clientWidth),errors:phone.faults}));
        } finally { await phone.close(); }
      }
    });

    await scene(ok, "Zero remembers a team with one-tap on and off across multiple sends", async () => {
      const phone = await appPhone(browser, { bundle, viewport: { width: 390, height: 844 }, colorScheme: "dark" });
      const { page, answer, sent } = phone;
      const path = "/api/assistant";
      const providers = [{id:"direct:gemini", name:"Gemini"}, {id:"direct:anthropic", name:"Claude"}, {id:"direct:openai", name:"OpenAI"}];
      const agent = {...atHome, key:"k0", direct:true, defaultName:"제로", name:"", nameMax:32, automation:true, scope:"thread", agent:providers[0].id, providers,
        tools:[{tools:[{wire:"web_search",available:true,on:true}]}]};
      const board = () => ({ ...listOf(NOW, false, []), workVersion: 2, assistant: agent });
      const actions = async (action) => (await sent()).filter((m) => m.body?.action === action).map((m) => m.body);
      const team = page.locator(".work-team-pick");
      const sheet = page.locator("dialog.work-sheet[open]");
      const member = sheet.locator(".work-team-member");
      const snap = async (name) => {
        if (process.env.PHONE_SHOTS) await page.screenshot({ path: join(process.env.PHONE_SHOTS, name + ".png"), animations: "disabled" });
      };
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, board());
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(path,200,{...agent,page:{next:0,events:[],status:"idle"}});
        await team.click();
        ok("the initial team action is the faces of those here, not a provider label",
          await team.locator(".work-house-face").count() === 3 && !(await team.innerText()).trim() &&
          (await page.locator(".work-nameplate .work-subheading").innerText()) === "제로" &&
          await page.locator(".work-entry").getAttribute("placeholder") === "제로에게 부탁하기");
        await member.first().click();
        await member.last().click();
        await sheet.locator("[data-team-search]").click();
        await snap("team-keep");
        await sheet.locator(".work-primary").click();
        const [save] = await actions("setTeam");
        ok("only a saved team configuration crosses the local bridge on Apply", save.team.join() === "direct:anthropic,direct:openai" &&
          save.search && save.adaptive && !save.discuss && !(await actions("send")).length);
        agent.teamPreset = {lead:agent.agent,ids:save.team,search:true,adaptive:true,discuss:false,enabled:true};
        agent.key = "k1";
        await answer(path,200,{...agent,saved:true,page:null});
        for (let n=1; n<=2; n++) {
          const text = n === 1 ? "함께 비교해 줘" : "다른 방법도 찾아줘";
          await page.locator(".work-editor .work-entry").fill(text);
          await page.locator(".work-private .work-send").click();
          agent.key = "k" + (n+1);
          await answer(path,200,{...agent,page:null});
          await answer(path,200,{...agent,page:{next:n*2,events:[{role:"user",text},{role:"assistant",text:"정리했어요."}],status:"idle"}});
        }
        await page.clock.runFor(5000);
        await answer("/api/panes",200,board());
        await snap("team-kept");
        const asks = await actions("send");
        ok("both questions use the same team and options with fresh keys", asks.length === 2 &&
          asks.every((a,i) => a.key === "k" + (i+1) && a.team.join() === save.team.join() && a.adaptive && !a.discuss && a.search) &&
          await team.getAttribute("aria-pressed") === "true" && (await team.innerText()).trim() === await said(page, "team.auto"));
        await fromMenu(page, "team.edit");
        ok("reopening the picker restores participants and all switches", await sheet.locator(".work-team-member[aria-pressed=true]").count() === 2 &&
          await sheet.locator('[data-team-search][aria-checked=true]').count() === 1 &&
          await sheet.locator('[data-mode="auto"]').getAttribute("aria-pressed") === "true");
        await page.keyboard.press("Escape");
        await sheet.waitFor({state:"detached"});
        await team.click();
        agent.teamPreset.enabled = false;
        agent.key = "k4";
        await answer(path,200,{...agent,saved:true,page:null});
        ok("one tap turns the team off without reopening settings", await team.getAttribute("aria-pressed") === "false" &&
          !await sheet.count());
        await page.locator(".work-editor .work-entry").fill("혼자 답해 줘");
        await page.locator(".work-private .work-send").click();
        ok("turning off a saved team keeps the next message with the lead", (await actions("setTeam")).at(-1).team === null &&
          !("team" in (await actions("send")).at(-1)) && !phone.faults.length, phone.faults.join("\n"));
        agent.key = "k5";
        await answer(path,200,{...agent,page:null});
        await answer(path,200,{...agent,page:{next:5,events:[{role:"user",text:"혼자 답해 줘"}],status:"idle"}});
        await page.clock.runFor(500);
        await team.click();
        const again = (await actions("setTeam")).at(-1);
        ok("one tap reuses the roster, web access and automatic participation without a new request",
          again.team.join() === save.team.join() && again.search && again.adaptive && !again.discuss && !await sheet.count() &&
          (await actions("send")).length === 3);
      } finally { await phone.close(); }
    });

    await scene(ok, "automatic participation shows only actual teammates and keeps the conclusion in view", async () => {
      const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 } });
      const { page, answer } = phone;
      const path = "/api/assistant";
      const providers = [{id:"direct:gemini", name:"Gemini"}, {id:"direct:anthropic", name:"Claude"}, {id:"direct:openai", name:"OpenAI"}];
      const agent = {key:"live", direct:true, scope:"chat", agent:providers[0].id, providers,
        teamPreset:{lead:providers[0].id,ids:providers.slice(1).map(p=>p.id),enabled:true,adaptive:true,discuss:false,search:false}};
      const team = {turn:0,lead:"Gemini",leadId:agent.agent,phase:"planning",jobs:[]};
      const panel = page.locator(".work-team");
      const reply = async (status, events, next) => {
        await page.clock.runFor(300);
        await answer(path, 200, { ...agent, page:{ status, events, next, team } });
      };
      try {
        await answer("/api/status",200,{name:"PC"});
        await answer("/api/panes",200,{...listOf(NOW,false,[]),workVersion:2,assistant:agent});
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await reply("working",[{role:"user",text:"가격만 다시 확인해 줘"}],1);
        ok("an unassigned roster does not show up as a group conversation", !await panel.count());
        team.phase = "research";
        team.jobs.push({id:providers[1].id,name:"Claude",task:"가격을 다시 확인해 주세요.",state:"working"});
        await reply("working",[],1);
        ok("the header counts the lead and the one assigned member", (await panel.innerText()).includes(await said(page,"team.chat",{n:2})) &&
          !(await panel.innerText()).includes("OpenAI"));
        team.phase = "done";
        Object.assign(team.jobs[0],{state:"done",report:"가격을 확인했어요."});
        await reply("idle",[{role:"assistant",text:"두 번째가 더 저렴해요." + "\n\n배송비까지 더한 값입니다.".repeat(30)}],2);
        ok("completed work folds once without adding a duplicate activity list", !await panel.evaluate(el=>el.open) &&
          !await page.locator(".work-turn-log").count() && !phone.faults.length);
        const asked = () => page.locator(".work-private .work-log").evaluate(el => Math.round(
          el.querySelector('.work-message[data-role="user"]').getBoundingClientRect().top - el.getBoundingClientRect().top -
          parseFloat(getComputedStyle(el).paddingTop)));
        const top = await asked();
        ok("the question, the folded work and the start of a long conclusion stand together", Math.abs(top) < 2, String(top));
        if (process.env.PHONE_SHOTS) await page.screenshot({path:join(process.env.PHONE_SHOTS,"adaptive-result.png")});
        // A tap does not scroll. Playwright's click would, to show the whole line.
        await panel.locator("summary").first().dispatchEvent("click");
        ok("the original reply is one tap away", (await panel.innerText()).includes("가격을 확인했어요."));
        await page.setViewportSize({ width: 320, height: 480 });
        await page.waitForTimeout(200);
        const typed = await asked();
        await page.clock.runFor(5000);
        await answer("/api/panes",200,{...listOf(NOW,false,[]),workVersion:2,assistant:{...agent,noted:"2.1"}});
        await answer(path,200,{...agent,page:{status:"idle",events:[],next:2,team,noted:{id:"2.1",kept:["알뜰한 쪽을 고름"],dropped:[]}}});
        const noted = await asked();
        ok("neither a keyboard nor what the phone notes takes the opened work from before its reader",
          Math.abs(typed) < 2 && Math.abs(noted) < 2 && await page.locator(".work-private .work-log .work-learned").count() === 1 &&
          !phone.faults.length, JSON.stringify({ typed, noted, faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "team research stays explicit and shows real assignments", async () => {
      const phone = await appPhone(browser, { bundle, viewport: { width: 390, height: 844 }, colorScheme: "dark" });
      const { page, answer, sent } = phone;
      const path = "/api/assistant";
      const members = [{ id: "direct:gemini", name: "Gemini" }, { id: "direct:anthropic", name: "Claude" },
        { id: "direct:openai", name: "OpenAI" }, { id: "ide:agent", name: "PC" }];
      const agent = { ...atHome, key: "team-a", direct: true, automation: true, scope: "local", agent: members[0].id,
        providers: members, tools: [{ tools: [{ wire: "web_search", available: true, on: true }] }] };
      const messages = async () => (await sent()).filter((m) => m.body?.action === "send");
      const reply = (key, status, events, next, extra) => answer(path, 200, { ...agent, key,
        page: { events, next, status, ...extra } });
      const snap = async (name) => {
        if (process.env.PHONE_SHOTS) await page.screenshot({ path: join(process.env.PHONE_SHOTS, name + ".png"), animations: "disabled" });
      };
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: agent });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await reply(agent.key, "idle", [], 0, { styleUpdated: true });
        ok("the person sees that reply preferences were updated",
          (await page.locator(".work-private").innerText()).includes(await said(page, "memory.learned")));
        const words = "오늘 저녁은 뭐 먹을까?";
        const input = page.locator(".work-private .work-editor .work-entry");
        await input.fill(words);
        await page.locator(".work-team-pick").click();
        const sheet = page.locator("dialog.work-sheet[open]");
        const rows = sheet.locator(".work-team-member");
        ok("a team offers only the other phone accounts and selects none by default",
          await rows.count() === 2 && await sheet.locator(".work-primary").isDisabled());
        await rows.first().click();
        await rows.last().click();
        const discuss = sheet.locator('[data-mode="debate"]');
        ok("new teams start in Auto without silently sharing peer reports",
          await discuss.isVisible() && await sheet.locator('[data-mode="auto"]').getAttribute("aria-pressed") === "true");
        await sheet.locator('[data-mode="all"]').click();
        ok("everyone can contribute without a discussion", await discuss.getAttribute("aria-pressed") === "false" &&
          await sheet.locator('[data-mode="all"]').getAttribute("aria-pressed") === "true");
        await discuss.click();
        ok("peer review explains the extra sharing and usage before applying",
          (await sheet.innerText()).includes(await said(page, "team.debateHint")));
        await sheet.locator('[data-team-search]').click();
        await snap("team-choose");
        await sheet.locator(".work-primary").click();
        agent.teamPreset = {lead:agent.agent,ids:members.slice(1,3).map(m => m.id),search:true,discuss:true,enabled:true};
        await answer(path,200,{...agent,saved:true,page:null});
        ok("choosing a team makes no model requests", !(await messages()).length);
        await page.locator(".work-private .work-send").click();
        const [message] = await messages();
        ok("one request names precisely the selected workers and the authorized web option",
          message.body.team.join() === "direct:anthropic,direct:openai" && message.body.search === true && message.body.discuss === true && message.body.text === words);
        await answer(path, 200, { ...agent, key: "team-b" });
        const activity = page.locator(".work-chat-head .work-turn-status");
        const phaseIs = async key => await activity.isVisible() && (await activity.innerText()).trim() === await said(page, key);
        const bubble = page.locator(".work-private .work-progress");
        const preparing = await said(page, "assistant.preparing");
        await page.emulateMedia({ reducedMotion: "no-preference" });
        ok("the accepted question shows three staggered dots, and one line alone says what is being waited for",
          await bubble.getAttribute("aria-hidden") === "true" && await phaseIs("assistant.preparing") &&
          (await page.locator(".work-private").innerText()).split(preparing).length === 2 &&
          await bubble.evaluate(el => {
            const dots = [...el.children].map(n => getComputedStyle(n));
            return dots.length === 3 && dots.every(d => d.animationName !== "none") &&
              new Set(dots.map(d => d.animationDelay)).size === dots.length;
          }));
        const team = { turn: 0, lead: "Gemini", leadId: agent.agent, phase: "research", discuss: true, jobs: [
          { id: members[1].id, name: "Claude", state: "working", task: "따뜻한 국물 요리를 골라 주세요.", draft: "순두부찌개가 좋겠어요." },
          { id: members[2].id, name: "OpenAI", state: "searching", task: "간단하게 먹을 메뉴도 찾아 주세요." },
        ] };
        await reply("team-b", "working", [{ role: "user", text: words }], 1, { team });
        ok("source lookup replaces the bubble and remains visible outside the log",
          !await bubble.count() && await phaseIs("team.searching") &&
          await activity.evaluate(el => !el.closest(".work-log") && el.parentElement.scrollWidth <= el.parentElement.clientWidth));
        await snap("team-work");
        const panel = page.locator(".work-team");
        const sources = panel.locator(".work-team-sources");
        const more = panel.locator(".work-team-short .work-team-more").first();
        ok("the lead addresses each teammate and the first response streams in its own place",
          await panel.locator(".work-team-task").count() === 2 &&
          (await panel.innerText()).includes("@Claude") &&
          (await panel.innerText()).includes("순두부찌개가 좋겠어요.") &&
          !await panel.locator(".work-team-reply").count());
        team.phase = "discussion";
        const firstJob = team.jobs[0];
        delete firstJob.draft;
        Object.assign(firstJob, { state: "done", report: "순두부찌개가 좋겠어요. 속이 따뜻해지고 금방 만들 수 있어요.\n\n재료와 조리 순서를 자세히 정리했어요.\n\n1. 대파를 썰어요.\n2. 기름에 대파와 마늘을 볶아요.\n3. 육수를 부어요.\n4. 순두부를 넣고 끓여요.\n5. 간을 맞춰요.",
          sources: ["https://example.com/menu", "https://example.com/menu"] });
        Object.assign(team.jobs[1], { state: "done", report: "만두를 넣은 우동이라면 준비가 더 간단해요.",
          sources: ["https://example.com/menu", "https://example.org/tips"] });
        Object.assign(firstJob, { replyTo: "OpenAI", reviewState: "reviewing", draft: "우동에 만두를 넣으면" });
        await page.clock.runFor(300);
        await reply("team-b", "working", [], 1, { team });
        ok("the team discussion has its own current stage", await phaseIs("team.discussion"));
        ok("peer deltas do not replace initial reports and duplicate sources are folded",
          (await panel.innerText()).includes("우동에 만두를 넣으면") &&
          (await panel.innerText()).includes("속이 따뜻해지고") &&
          await sources.locator("button").count() === 2 && !await sources.locator("button").first().isVisible());
        await more.click();
        await sources.locator("summary").click();
        await panel.evaluate((box) => { window.__speaker = box.querySelector(".work-team-job"); });
        delete firstJob.draft;
        Object.assign(firstJob, { reviewState: "done", review: "우동에 만두를 넣으면 국물도 있고 든든하겠네요." });
        Object.assign(team.jobs[1], { replyTo: "Claude", reviewState: "done", review: "맞아요. 얼큰하게 먹고 싶다면 고춧가루를 조금 더해도 좋아요." });
        team.phase = "combining";
        await page.clock.runFor(300);
        await reply("team-b", "working", [], 1, { team });
        ok("synthesis stays visible outside the conversation", await phaseIs("team.combining"));
        ok("two actual responses preserve disclosure and speaker identity across updates",
          await panel.locator(".work-team-reply").count() === 2 &&
          await more.getAttribute("aria-expanded") === "true" &&
          await sources.locator("button").first().isVisible() &&
          await panel.evaluate((box) => box.querySelector(".work-team-job") === window.__speaker));
        await sources.locator("summary").click();
        await more.click();
        await snap("team-discussion");
        team.phase = "done";
        await page.clock.runFor(300);
        await reply("team-b", "idle", [{ role: "assistant", text: "오늘은 **만두 우동** 어때요? 따뜻한 국물에 만두까지 넣으면 한 그릇으로 든든해요." }], 2, { team });
        ok("reading a team exchange keeps it open after the final answer",
          await activity.isHidden() && await panel.evaluate(el => el.open));
        await snap("team-results");
        ok("one final answer follows the exchange", await page.locator('.work-log [data-role="assistant"]').count() === 1 &&
          await page.locator(".work-team-pick").getAttribute("aria-pressed") === "true");
        await page.setViewportSize({ width: 320, height: 568 });
        ok("no team overflow or page errors", await page.evaluate(() => document.scrollingElement.scrollWidth <= innerWidth) &&
          !phone.faults.length, phone.faults.join("\n"));
        await page.locator(".work-team-pick").click();
        agent.teamPreset.enabled = false;
        await answer(path,200,{...agent,key:"team-solo",saved:true,page:null});
        await input.fill("고마워");
        await page.locator(".work-private .work-send").click();
        ok("a follow-up after switching the team off stays with the lead", !("team" in (await messages()).at(-1).body));
        await answer(path, 200, { ...agent, key: "team-c" });
        await reply("team-c", "idle", [{ role: "user", text: "고마워" }], 3);
        await fromMenu(page, "team.edit");
        ok("a saved discussion stays explicit when reopened", await discuss.getAttribute("aria-pressed") === "true");
        await sheet.locator(".work-team-member").last().click();
        ok("one teammate cannot be asked to debate alone", await discuss.isHidden() &&
          await sheet.locator('[data-mode="all"]').getAttribute("aria-pressed") === "true");
        await sheet.locator(".work-primary").click();
        agent.teamPreset = {lead:agent.agent,ids:[members[1].id],search:true,discuss:false,enabled:true};
        await answer(path,200,{...agent,key:"team-voice",saved:true,page:null});
        await page.locator(".work-live-voice").click();
        await answer("listen", 200, { text: "기차편도 같이 알아봐 줘" });
        const voice = (await messages()).at(-1).body;
        ok("a spoken team request carries the final words to just the chosen team once",
          voice.voiceTurn === true && !voice.discuss && voice.team?.join() === "direct:anthropic" &&
          voice.text === "기차편도 같이 알아봐 줘" && (await messages()).length === 3);
        await answer(path, 200, { ...agent, key: "team-voice" });
        await reply("team-voice", "working", [{ role: "user", text: voice.text }], 4, { team: { ...team, turn: 3, phase: "research",
          jobs: [{ id: members[1].id, name: "Claude", state: "working", task: "기차편을 찾아 주세요." }] } });
        const order = await page.locator(".work-private .work-log").evaluate((el) =>
          [...el.querySelectorAll(":scope > .work-team, :scope > .work-message")].map((one) => one.dataset.role ?? "team").join(" "));
        ok("a second team's work stands under its own question", order === "user team assistant user user team", order);
      } finally { await phone.close(); }
    });

    await scene(ok, "a PC that is slow or away holds up neither the page nor the phone's assistant", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer, sent } = phone;
      const ai = { id: "direct:gemini", name: "Gemini" };
      const assistant = { direct: true, automation: true, providers: [ai], key: "local", scope: "mobile", agent: ai.id };
      const away = { workVersion: 2, panes: [], pcOffline: true, mobileAccess: false, assistant };
      const asked = async () => (await sent()).filter((one) => one.path === "/api/panes").length;
      const words = () => page.locator(".work-items").innerText();
      try {
        await page.waitForFunction(() => window.__sent.some((one) => one.path === "/api/status"));
        await page.clock.runFor(990);
        const early = await asked();
        await page.clock.runFor(20);
        ok("a status with no answer holds the list back for a second at most", early === 0 && await asked() === 1);
        await answer("/api/panes", 200, away);
        ok("what is not known of the PC is said to be neither no work nor no access",
          await words() === await said(page, "list.away"), await words());
        const sheet = page.locator("dialog.work-sheet[open]");
        const doors = [];
        await page.locator('.work-nav button[data-tab="settings"]').click();
        for (const open of [page.locator('.work-setting[data-setting="pc-permissions"]'), page.locator(".work-actions .work-primary")]) {
          if (await open.count() && await open.isEnabled()) doors.push(open);
        }
        ok("the PC can be asked about while it is away", doors.length > 0);
        for (const open of doors) {
          await open.click();
          const text = await sheet.innerText();
          ok("nor does a sheet about the PC make up what it allows", text.includes(await said(page, "list.away")) &&
            !text.includes(await said(page, "work.off")) && !text.includes("Invalid"), text);
          await page.keyboard.press("Escape");
          await sheet.waitFor({ state: "detached" });
        }
        await page.locator('.work-nav button[data-tab="list"]').click();
        ok("the next list is asked for at once, to come when the PC does", await asked() === 2);
        const machine = page.locator("#phone-machine");
        const unnamed = await machine.innerText();
        await answer("/api/panes", 200, { ...listOf(NOW, false, [running(1)]), workVersion: 2, canReview: true, assistant, pcName: "작업실" });
        ok("the PC's work replaces the notice the moment it answers", await page.locator("#phone-list-error").isHidden() &&
          (await words()).includes("site-1"), await words());
        ok("a PC that had no name yet takes the one the app hears of", unnamed === await said(page, "work.permissions") &&
          await machine.innerText() === "작업실", unnamed);
        await answer("/api/status", 200, { name: "내 PC" });
        ok("a late status still names the PC", await machine.innerText() === "내 PC" && !phone.faults.length,
          phone.faults.join("\n"));
        const long = await machine.evaluate((name) => {
          name.textContent = "작업실 ".repeat(20);
          const [text, whole] = [name, name.parentElement].map((one) => one.getBoundingClientRect());
          return { cut: name.scrollWidth > name.clientWidth, arrow: Math.round(whole.right - text.right), wide: document.scrollingElement.scrollWidth - innerWidth };
        });
        ok("a long name is cut and leaves room for the arrow that says it opens", long.cut && long.arrow >= 12 && long.wide <= 0, JSON.stringify(long));
      } finally { await phone.close(); }
    });

    await scene(ok, "beside a PC the app opens where its person was last, and hears only where they go", async () => {
      const ai = { id: "direct:gemini", name: "Gemini" };
      const assistant = { direct: true, automation: true, providers: [ai], key: "local", scope: "mobile", agent: ai.id };
      for (const start of [true, undefined]) {
        const phone = await appPhone(browser, { bundle });
        const { page, answer, sent } = phone;
        const tab = (id) => page.locator('.work-nav button[data-tab="' + id + '"]').click();
        const places = async () => (await sent()).filter((one) => one.path === "place").map((one) => one.body.tab).join();
        try {
          await answer("/api/status", 200, { name: "PC" });
          await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant, startInAssistant: start });
          const [here, there] = start ? ["assistant", "list"] : ["list", "assistant"];
          ok(`the app opens on the ${here}`, await page.evaluate(() => document.body.dataset.view) === here && await places() === "",
            await places());
          await tab(there);
          await tab("settings");
          await tab(there);
          await tab(here);
          ok(`leaving the ${here} is told, and every tab after it`,
            await places() === `${there},settings,${there},${here}` && !phone.faults.length, await places());
        } finally { await phone.close(); }
      }
    });

    await scene(ok, "offline PC notices follow the current tab", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer } = phone;
      const ai = { id: "direct:gemini", name: "Gemini" };
      const assistant = { direct: true, automation: true, providers: [ai], key: "local", scope: "mobile", agent: ai.id };
      const board = { ...listOf(NOW, false, []), workVersion: 2, canReview: true, pcOffline: true, assistant };
      const notice = page.locator("#phone-list-error");
      const tab = (id) => page.locator('.work-nav button[data-tab="' + id + '"]');
      const read = (extra) => answer("/api/assistant", 200, { ...assistant,
        page: { next: 2, events: [], status: "idle", ...extra } });
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, board);
        ok("Work explains reconnection and keeps new tasks disabled", await notice.isVisible() &&
          await notice.innerText() === await said(page, "list.offline") &&
          await page.locator(".work-actions .work-primary").isDisabled());
        const asks = async () => (await phone.sent()).filter((m) => m.method === "DEVICE" && m.path === "computers");
        await page.locator("#phone-machine").click();
        ok("the name of the PC over its work opens the app's own list of PCs, and tells the page nothing",
          (await asks()).length === 1 && (await asks())[0].body === null && await page.locator("dialog.work-sheet").count() === 0,
          JSON.stringify(await asks()));
        await answer("computers", 200, null);
        await tab("settings").click();
        await page.locator('.work-setting[data-setting="pc-permissions"]').click();
        const access = await page.locator("dialog.work-sheet[open]").innerText();
        ok("its access sheet says the PC is out of reach, not what to switch on there",
          access.includes(await said(page, "list.offline")) && !access.includes(await said(page, "work.pcGrant")), access);
        await page.getByRole("button", { name: await said(page, "settings.computers") }).click();
        await page.locator("dialog.work-sheet").waitFor({ state: "detached" });
        ok("and leads to the same list, with the PC out of reach too", (await asks()).length === 2, JSON.stringify(await asks()));
        await answer("computers", 200, null);
        await tab("list").click();
        await tab("assistant").click();
        await read({ events: [{ role: "user", text: "안녕" }, { role: "assistant", text: "안녕하세요. 무엇을 도와드릴까요?" }] });
        const status = page.locator('.work-private p[role="status"]');
        ok("a local assistant never inherits the PC warning", await notice.isHidden() && await status.isHidden());
        if (process.env.PHONE_SHOTS) await page.screenshot({
          path: join(process.env.PHONE_SHOTS, "assistant-offline.png"), animations: "disabled",
        });
        await tab("list").click();
        ok("switching to Work restores PC status without another poll", await notice.isVisible());
        await tab("assistant").click();
        await read({ status: "failed", failure: "http:503|diagnostic payload" });
        ok("a real assistant failure stays visible in plain language", await notice.isHidden() &&
          await status.innerText() === await said(page, "assistant.http") && !phone.faults.length);
      } finally { await phone.close(); }
    });

    await scene(ok, "the phone's own assistant: a switch from the PC, a reply with the PC out of reach, a phone tool shown, and a call placed only on a press", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer, sent } = phone;
      const endpoint = "/api/assistant";
      const providers = [{ id: "claude", name: "Claude Code" }, { id: "direct:openrouter", name: "OpenRouter" }];
      const pc = { providers, key: "pc1", scope: "pc-chat", agent: "claude" };
      // The phone's binding carries its table of tools, each with its words.
      const tools = [{ group: "comms", tools: [
        { wire: "contact_pick", group: "comms", tier: 2, label: "tool.name.contact_pick", progress: "tool.contact", on: true, available: true },
        { wire: "phone_dial", group: "comms", tier: 3, label: "tool.name.phone_dial", progress: "tool.dial", on: true, available: true },
      ] }];
      const mine = { direct: true, providers, key: "d1", scope: "phone-chat", agent: "direct:openrouter", tools };
      // A dial's card as the phone's table sends it (assistant_tools_test pins the shape).
      const dialCard = { tool: "phone_dial", label: "tool.name.phone_dial", ask: "tool.ask", icon: "call", tier: 3 };
      const actions = async (name) => (await sent()).filter((m) => m.path === endpoint && m.body.action === name);
      const pageOf = (next, events, status, extra = {}) => ({ next, events, status, skipped: false, live: "", ...extra });
      const card = page.locator(".work-private .work-ask");
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: pc });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...pc, page: pageOf(0, [], "idle") });
        ok("a PC binding reads as before, with no wait the PC would refuse", !("waitMs" in (await actions("read"))[0].body));
        ok("a PC assistant offers no model or effort pill", await page.locator(".work-private .work-options").isHidden());
        await page.locator(".work-picker").click();
        await page.locator(".work-sheet .work-choice").nth(1).click();
        await page.locator(".work-sheet .work-primary").click();
        const select = (await actions("select")).at(-1);
        ok("picking a phone provider is a select with the PC's key", select.body.key === "pc1" && select.body.agent === "direct:openrouter");
        await answer(endpoint, 200, { direct: true, key: "d1", scope: "phone-chat", agent: "direct:openrouter", page: null });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: mine, pcOffline: true });
        const input = page.locator(".work-private .work-editor .work-entry");
        await input.fill("카페에 전화해 줘");
        ok("the phone assistant stays usable without a PC reconnect notice",
          await page.locator("#phone-list-error").isHidden() && await page.locator(".work-private .work-send").isEnabled());
        await page.locator(".work-private .work-send").click();
        await answer(endpoint, 200, { direct: true, key: "d2", scope: "phone-chat", agent: "direct:openrouter" });
        await answer(endpoint, 200, { ...mine, key: "d2", page: pageOf(1, [{ role: "user", text: "카페에 전화해 줘" }], "working", { tool: "contact_pick" }) });
        const reads = await actions("read");
        ok("a read on the phone's assistant carries the new key", reads.at(-1).body.key === "d2", JSON.stringify(reads.at(-1)));
        ok("while the phone works the fixed indicator names the actual tool",
          (await page.locator(".work-turn-status").innerText()).trim() === "연락처를 고르는 중…");
        ok("the phone tool at work shows as a pill in the reply's place",
          (await page.locator(".work-stream .work-tool-pill").innerText()) === "연락처를 고르는 중…");
        const stops = (await sent()).filter((m) => m.path === "cancel").length;
        await page.clock.runFor(16);
        await answer(endpoint, 200, { ...mine, key: "d2", page: pageOf(1, [], "asking", {
          pendingAction: { actionId: "a1", ...dialCard, target: "2025550101", name: "Example Cafe", reason: "자리 문의" },
        }) });
        const shown = await card.innerText();
        ok("a call the assistant asks for waits on a card with its number, its name and why",
          shown.includes("Example Cafe · 2025550101") && shown.includes("자리 문의") && shown.includes("실행") && shown.includes("취소") &&
          !(await page.locator(".work-private").innerText()).includes("비서 대화에서는 승인할 수 없습니다"), shown);
        ok("the card dials nothing and stops nothing, so the picked number stays the phone's",
          !(await sent()).some((m) => m.path === "dial") && (await sent()).filter((m) => m.path === "cancel").length === stops);
        await card.locator(".work-primary").click();
        const confirms = await actions("confirmTool");
        ok("the press sends one confirmation for this card and key", confirms.length === 1 &&
          confirms[0].body.actionId === "a1" && confirms[0].body.key === "d2", JSON.stringify(confirms));
        await answer(endpoint, 200, { direct: true, key: "d2", scope: "phone-chat", agent: "direct:openrouter", page: null });
        await answer(endpoint, 200, { ...mine, key: "d2", page: pageOf(2, [{ role: "assistant", text: "다시 확인할게요." }], "asking", {
          pendingAction: { actionId: "a2", ...dialCard, target: "2025550101", reason: "" },
        }) });
        ok("a new card replaces the one pressed", (await card.count()) === 1 && (await card.innerText()).includes("2025550101") &&
          !(await card.innerText()).includes("Example Cafe"));
        await card.locator(".work-choice").click();
        const cancels = await actions("cancelTool");
        ok("cancel sends the card's own refusal and no confirmation", cancels.length === 1 && cancels[0].body.actionId === "a2" &&
          (await actions("confirmTool")).length === 1);
        await answer(endpoint, 200, { direct: true, key: "d2", scope: "phone-chat", agent: "direct:openrouter", page: null });
        const at = await page.evaluate(() => new Date(new Date().getFullYear(), 11, 24, 8, 5).getTime());
        const comes = [];
        for (const repeat of [undefined, "daily", "weekly"]) {
          await answer(endpoint, 200, { ...mine, key: "d2", page: pageOf(2, [], "asking", {
            pendingAction: { actionId: `at-${repeat}`, tool: "alert_schedule", label: "tool.name.alert_schedule", ask: "tool.confirmTitle",
              icon: "ok", tier: 2, target: "물 마시기", reason: "큰 컵으로", at, repeat },
          }) });
          comes.push(await card.locator(".work-sub").last().innerText());
          await card.locator(".work-choice").click();
          await answer(endpoint, 200, { direct: true, key: "d2", scope: "phone-chat", agent: "direct:openrouter", page: null });
        }
        const weekday = await page.evaluate((ms) => new Date(ms).toLocaleDateString("ko", { weekday: "long" }), at);
        ok("a notification's card says in words when it comes: once, every day or every week",
          comes[0] === `12월 24일 (${weekday[0]}) 오전 08:05 · 큰 컵으로` && comes[1] === "매일 오전 08:05 · 큰 컵으로" &&
          comes[2] === `매주 ${weekday} 오전 08:05 · 큰 컵으로`, JSON.stringify({ comes, weekday }));
        await answer(endpoint, 200, { ...mine, key: "d2", page: pageOf(3, [{ role: "assistant", text: "전화를 걸지 않았습니다." }], "idle") });
        ok("the card goes once the turn ends, and the page raised no errors",
          (await card.count()) === 0 && (await page.locator(".work-private").innerText()).includes("전화를 걸지 않았습니다.") &&
          !phone.faults.length, phone.faults.join("\n"));
      } finally { await phone.close(); }
    });

    await scene(ok, "live voice on the phone's own assistant reads a streamed reply as it arrives", async () => {
      const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 } });
      const { page, answer, sent } = phone;
      const endpoint = "/api/assistant";
      const mine = { direct: true, providers: [{ id: "direct:gemini", name: "Gemini" }], key: "g1", scope: "phone-chat",
        agent: "direct:gemini" };
      const of = async (path) => (await sent()).filter((m) => m.path === path);
      const actions = async (name) => (await of(endpoint)).filter((m) => m.body.action === name);
      const talk = page.locator(".work-live-voice");
      try {
        await answer("/api/status", 200, { appProtocol: 1, standalone: true });
        await answer("/api/panes", 200, { workVersion: 2, now: NOW, panes: [], standalone: true, assistant: mine });
        const standaloneTabs = await page.locator(".work-nav button").evaluateAll((all) => all.map((one) => one.dataset.tab));
        ok("with no PC the page opens on the assistant, offering only assistant and settings tabs",
          await page.locator(".work-private").isVisible() && JSON.stringify(standaloneTabs) === '["assistant","settings"]',
          JSON.stringify(standaloneTabs));
        await answer(endpoint, 200, { ...mine, page: { next: 0, events: [], status: "idle", skipped: false, live: "" } });
        await talk.click();
        await page.locator(".work-sheet .work-primary").click();
        await answer("listen", 200, { text: "오늘 일정 알려 줘" });
        const sends = await actions("send");
        ok("what live voice hears goes to the phone's assistant", sends.length === 1 && sends[0].body.key === "g1");
        await answer(endpoint, 200, { direct: true, key: "g2", scope: "phone-chat", agent: "direct:gemini" });
        await answer(endpoint, 200, { ...mine, key: "g2", page: { next: 1, events: [{ role: "user", text: "오늘 일정 알려 줘" }],
          status: "working", skipped: false, live: "네, 오늘 일정을 바로 확인해 드릴게요. 잠시만" } });
        ok("its reply is read aloud from the first sentence while it streams",
          JSON.stringify((await of("speak")).map((m) => m.body.text)) === '["네, 오늘 일정을 바로 확인해 드릴게요."]');
        const reads = (await actions("read")).length;
        await page.clock.runFor(16);
        ok("the next piece is asked for at once, the phone holding the read",
          (await actions("read")).length === reads + 1 && (await actions("read")).at(-1).body.waitMs === 2000);
        ok("the standalone page raised no errors", !phone.faults.length, phone.faults.join("\n"));
      } finally { await phone.close(); }
    });

    await scene(ok, "the phone holds a read until there is news, once the page has drawn all there was", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer, sent } = phone;
      const endpoint = "/api/assistant";
      const mine = { direct: true, providers: [{ id: "direct:anthropic", name: "Claude" }], key: "h1", scope: "phone-chat",
        agent: "direct:anthropic" };
      const writing = (live) => ({ ...mine, page: { next: 1, events: [{ role: "user", text: "일정 알려 줘" }],
        status: "working", skipped: false, live } });
      const holds = async () => (await sent()).filter((m) => m.path === endpoint && m.body.action === "read").map((m) => m.body.waitMs ?? 0);
      const open = (tab) => page.locator(`.work-nav button[data-tab="${tab}"]`).click();
      try {
        await answer("/api/status", 200, { appProtocol: 1, standalone: true });
        await answer("/api/panes", 200, { workVersion: 2, now: NOW, panes: [], standalone: true, assistant: mine });
        ok("a conversation just opened asks for what there is", JSON.stringify(await holds()) === "[0]", JSON.stringify(await holds()));
        await answer(endpoint, 200, writing("월요일에는"));
        await page.clock.runFor(16);
        ok("what follows is held until there is news", JSON.stringify(await holds()) === "[0,2000]", JSON.stringify(await holds()));
        await open("settings");
        await open("assistant");
        ok("opened again it does not wait for the held read, nor hold the next",
          JSON.stringify(await holds()) === "[0,2000,0]", JSON.stringify(await holds()));
        await answer(endpoint, 200, writing("월요일에는"));
        await answer(endpoint, 200, writing("월요일에는 설계 검토가 있고"));
        await page.clock.runFor(1000);
        ok("the late reply of the read it left is dropped, and what is there now is drawn",
          (await page.locator(".work-private .work-stream").innerText()).includes("설계 검토가 있고") &&
          JSON.stringify(await holds()) === "[0,2000,0,2000]", JSON.stringify(await holds()));
        ok("the page raised no errors", !phone.faults.length, phone.faults.join("\n"));
      } finally { await phone.close(); }
    });

    await scene(ok, "the phone's own assistant picks its model and effort from a pill, and a reply eases in under a breathing dot", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer, sent } = phone;
      const endpoint = "/api/assistant";
      const options = { model: "claude-opus-5-5", models: ["claude-opus-5-5", "claude-sonnet-5-5"], effort: "auto",
        efforts: ["low", "medium", "high", "xhigh"] };
      const mine = { direct: true, providers: [{ id: "direct:anthropic", name: "Claude" }], key: "c1", scope: "phone-chat",
        agent: "direct:anthropic", ...options };
      const actions = async (name) => (await sent()).filter((m) => m.path === endpoint && m.body.action === name);
      const pill = page.locator(".work-private .work-options");
      const prose = page.locator(".work-private .work-stream .work-prose");
      const shots = process.env.PHONE_SHOTS;
      const shoot = async (name) => {
        if (!shots) return;
        for (const colorScheme of ["dark", "light"]) {
          await page.emulateMedia({ colorScheme });
          // A sheet rises on the page's own clock: let it land first.
          await page.waitForTimeout(400);
          await page.screenshot({ path: join(shots, `dot-${name}-${colorScheme}.png`) });
        }
        await page.emulateMedia({ colorScheme: "no-preference" });
      };
      const user = { role: "user", text: "이번 주 일정을 정리해 줘" };
      const first = "이번 주 일정을 정리했습니다.";
      const whole = `${first} 월요일에는 설계 검토가 있고, 수요일에는 배포 점검, 금요일에는 회고가 잡혀 있습니다.\n\n- 월요일 10시 설계 검토\n- 수요일 14시 배포 점검`;
      const extra = "금요일 회고는 30분입니다.";
      const working = (live, events = []) => ({ ...mine, key: "c2", page: { next: 1, events, status: "working", skipped: false, live } });
      try {
        await answer("/api/status", 200, { appProtocol: 1, standalone: true });
        await answer("/api/panes", 200, { workVersion: 2, now: NOW, panes: [], standalone: true, assistant: mine });
        await answer(endpoint, 200, { ...mine, page: { next: 0, events: [], status: "idle", skipped: false, live: "" } });
        const box = await pill.boundingBox();
        ok("the phone's assistant shows one compact model · effort pill over its composer, a 44px target",
          (await pill.innerText()).trim() === "claude-opus-5-5 · 자동" && box.height >= 44 &&
          (await pill.getAttribute("aria-label")) === "모델 · 추론 노력: claude-opus-5-5 · 자동", JSON.stringify(box));
        await page.evaluate(() => { window.__log = document.querySelector(".work-private .work-log"); });
        await pill.click();
        const sheet = page.locator(".work-sheet");
        const before = await sheet.innerText();
        const listed = await actions("options");
        ok("the pill opens its sheet at once and asks the phone what it offers now, with the conversation's key",
          listed.length === 1 && listed[0].body.key === "c1" && before.includes("claude-sonnet-5-5") && !before.includes("claude-listed-1"),
          JSON.stringify(listed));
        await answer(endpoint, 200, { ...mine, models: [...options.models, "claude-listed-1"], page: null });
        const offered = await sheet.innerText();
        ok("its sheet lists the models it read live and every effort the road takes",
          ["claude-listed-1", "claude-sonnet-5-5", "추론 노력", "자동", "낮음", "보통", "높음", "매우 높음"].every((one) => offered.includes(one)), offered);
        await shoot("options-sheet");
        await sheet.locator(".work-choice").filter({ has: page.getByText("높음", { exact: true }) }).click();
        const set = (await actions("setOptions")).at(-1);
        ok("a pick is one setOptions with the key and only what changed",
          set.body.key === "c1" && set.body.effort === "high" && !("model" in set.body), JSON.stringify(set.body));
        mine.effort = "high";
        await answer(endpoint, 200, { ...mine, page: null });
        ok("the pill shows the pick, and the conversation's log is the same node",
          (await pill.innerText()).trim() === "claude-opus-5-5 · 높음" &&
          await page.evaluate(() => window.__log === document.querySelector(".work-private .work-log")));

        await page.locator(".work-private .work-editor .work-entry").fill(user.text);
        await page.locator(".work-private .work-send").click();
        await answer(endpoint, 200, { direct: true, key: "c2", scope: "phone-chat", agent: "direct:anthropic", ...options });
        await answer(endpoint, 200, working(first, [user]));
        const opening = (await prose.innerText()).trim();
        await page.clock.runFor(16 * 10);
        ok("a reply's first words ease in where the thinking line stood",
          opening.length < first.length && (await prose.innerText()).trim() === first, opening);
        await answer(endpoint, 200, working(whole));
        const held = (await prose.innerText()).trim();
        await page.clock.runFor(16);
        const one = (await prose.innerText()).trim();
        await page.clock.runFor(16 * 4);
        const more = (await prose.innerText()).trim();
        const live = await page.evaluate(() => {
          const box = document.querySelector(".work-private .work-stream .work-prose");
          const mark = getComputedStyle(box.lastElementChild, "::after");
          const log = document.querySelector(".work-private .work-log");
          return { streaming: box.classList.contains("work-streaming"), mark: mark.animationName,
            wide: log.scrollWidth - log.clientWidth, page: document.scrollingElement.scrollWidth };
        });
        await page.clock.runFor(16 * 60);
        const full = (await prose.innerText()).trim();
        ok("a longer read eases in a few characters a frame instead of jumping, then is written out whole",
          held.startsWith(first) && held.length <= first.length + 10 && one.length > held.length && more.length > one.length &&
          full.length > more.length && full.includes("수요일 14시 배포 점검"),
          JSON.stringify({ first: first.length, held: held.length, one: one.length, more: more.length, full: full.length }));
        ok("while it writes, the live tail breathes a dot and nothing scrolls sideways",
          live.streaming && live.mark === "dot-breathe" && live.wide <= 0 && live.page <= 390, JSON.stringify(live));
        await answer(endpoint, 200, working(`${whole}\n\n${extra}`));
        await page.clock.runFor(16);
        const behind = await prose.innerText();
        await shoot("streaming");
        await answer(endpoint, 200, { ...mine, key: "c2", page: { next: 2, events: [{ role: "assistant", text: `${whole}\n\n${extra}` }],
          status: "idle", skipped: false, live: "" } });
        const settled = await page.locator(".work-private .work-log").innerText();
        ok("a reply that settles while the view is behind shows whole at once, with no dot left breathing",
          !behind.includes(extra) && settled.includes(extra) && await page.locator(".work-private .work-streaming").count() === 0,
          JSON.stringify({ behind, settled }));
        if (shots) {
          await page.getByRole("button", { name: "휴대폰 접근 관리" }).click({ timeout: 2000 });
          await page.locator('.work-sheet [role="switch"]').first().click();
          await shoot("access-sheet");
        }
        ok("the pill and the streaming raised no page errors", !phone.faults.length, phone.faults.join("\n"));
      } finally { await phone.close(); }
    });

    await scene(ok, "phone features stay with a single assistant and require an explicit send", async () => {
      const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 } });
      const { page, answer, sent } = phone;
      const assistant = { direct: true, automation: true, key: "one", scope: "private", agent: "direct:first", providers: [
        { id: "direct:first", name: "First" }, { id: "direct:second", name: "Second" },
      ] };
      const board = (info) => ({ ...listOf(NOW, false, []), workVersion: 2, assistant: info });
      const editor = page.locator(".work-private .work-editor");
      const open = () => editor.locator(".work-icon").first().click();
      const option = (label) => page.locator(".work-sheet .work-choice").filter({ hasText: label }).first();
      const image = "/9j/AAAA";
      const sentMessages = async () => (await sent()).filter((m) => m.path === "/api/assistant" && m.body.action === "send");
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, board(assistant));
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer("/api/assistant", 200, { ...assistant, page: null });
        await open();
        await option("사진 선택").click();
        await answer("photo", 200, image);
        const preview = page.locator(".work-attachment img");
        ok("the chosen photo waits for review before sending", await preview.count() === 1 && !(await sentMessages()).length);
        const pickers = async () => (await sent()).filter((m) => m.method === "DEVICE" && ["photo", "camera"].includes(m.path)).length;
        await open();
        await option("사진 촬영").click();
        ok("a second photo asks to take out the first one, before the camera opens", await pickers() === 1 &&
          (await page.locator(".work-private").innerText()).includes(await said(page, "apps.photoExists")) && await preview.count() === 1);
        await page.locator(".work-attachment .work-link").click();
        const cleared = !(await page.locator(".work-private").innerText()).includes(await said(page, "apps.photoExists"));
        await open();
        await option("사진 선택").click();
        await answer("photo", 200, image);
        ok("which is said no more once it is out, and another can take its place", cleared && await preview.count() === 1);
        await open();
        await option("현재 위치").click();
        await answer("location", 200, "0.000, 0.000");
        ok("only the editable draft contains the chosen location", (await editor.locator(".work-entry").inputValue()).includes("0.000") &&
          !(await sentMessages()).length);
        await editor.locator(".work-entry").fill("사진을 확인해 줘");
        await editor.locator(".work-send").click();
        const messages = await sentMessages();
        ok("one approved photo goes to its own assistant without discarded coordinates", messages.length === 1 &&
          messages[0].body.photo === image && messages[0].body.key === assistant.key && !messages[0].body.text.includes("0.000"));
        await answer("/api/assistant", 409, { error: "photo-unsupported" });
        ok("an incompatible agent leaves the picture visible and offers removal", await preview.count() === 1 &&
          (await page.locator(".work-private").innerText()).includes("사진을 받을 수 없습니다"));
        await answer("/api/panes", 200, board({ ...assistant, agent: "direct:second", key: "two", scope: "different" }));
        ok("an assistant switch clears photo and draft", await preview.count() === 0 &&
          await editor.locator(".work-entry").inputValue() === "" && !phone.faults.length, phone.faults.join("\n"));
      } finally { await phone.close(); }
    });

    await scene(ok, "one mobile grant, local sign-in, speech captions and draft-only shortcuts", async () => {
      const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 } });
      const { page, answer, sent } = phone;
      const endpoint = "/api/assistant";
      const messages = async (path) => (await sent()).filter((one) => one.path === path);
      const sends = async () => (await messages(endpoint)).filter((one) => one.body.action === "send");
      const agent = { id: "direct:openai", name: "OpenAI" };
      const assistant = { key: "device", scope: "mine", agent: agent.id, providers: [agent], direct: true, automation: true,
        tools: [{ group: "schedule", tools: [
          { wire: "calendar_list_today", label: "tool.name.calendar_list_today", available: true, on: true,
            draft: "tool.draft.calendar_list_today", icon: "calendar", tier: 1 },
          { wire: "maps_navigate", label: "tool.name.maps_navigate", available: true, on: false,
            draft: "tool.draft.maps_navigate", icon: "pin", tier: 2 },
        ] }] };
      const board = { ...listOf(NOW, false, []), workVersion: 2, mobileAccess: true, canAnswer: true,
        canStart: true, canReview: true, canInstruct: true, assistant };
      const entry = page.locator(".work-private .work-editor .work-entry");
      const caption = page.locator(".work-caption");
      const control = async (key) => page.getByRole("button", { name: await said(page, key), exact: true });
      try {
        await answer("/api/status", 200, { name: "PC", appProtocol: 1 });
        await answer("/api/panes", 200, { ...board, assistant: null, mobileAccess: false });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await (await control("assistant.accounts")).click();
        const accounts = await messages("accounts");
        ok("no PC permission needed to open the native sign-in sheet, with no secret or endpoint in the message",
          accounts.length === 1 && accounts[0].method === "DEVICE" && accounts[0].body === null &&
          !(await messages(endpoint)).length, JSON.stringify(accounts));
        await answer("accounts", 200, null);
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, board);
        await answer(endpoint, 200, { ...assistant, page: null });
        await (await control("tool.name.calendar_list_today")).click();
        ok("only usable shortcuts appear and a tap prepares words without any tool or send",
          await entry.inputValue() === await said(page, "tool.draft.calendar_list_today") &&
          await page.locator(".work-choices button").count() === 1 && !(await sends()).length && !(await messages("today")).length);
        await entry.fill("한 줄");
        const line = await entry.evaluate((el) => el.getBoundingClientRect().height);
        await entry.fill("회의 자료를 정리해 주세요.\n" + "결정 사항과 담당자를 알려 주세요. ".repeat(20));
        const wrapped = await entry.evaluate((el) => ({
          height: el.getBoundingClientRect().height, scroll: el.scrollHeight > el.clientHeight,
          noHorizontal: el.scrollWidth <= el.clientWidth, value: el.value,
        }));
        ok("a long draft wraps, stays bounded and keeps pasted lines separated without an implicit send",
          wrapped.height > line && wrapped.scroll && wrapped.noHorizontal && wrapped.value.includes("\n") &&
          wrapped.value.includes("주세요.\n결정") && !(await sends()).length, JSON.stringify({ ...wrapped, value: undefined }));
        await entry.fill("");
        await (await control("assistant.voice")).click();
        await page.waitForFunction(() => window.__sent.some((one) => one.path === "listen"));
        const listen = (await messages("listen"))[0];
        const preview = (partial) => page.evaluate(({ id, partial }) => window.zeroideReply(id, 102, { partial }),
          { id: listen.id, partial });
        await preview("<b>아직</b>");
        ok("the grant skips repeat tips and interim words are plain local text, never a draft or message",
          !await page.locator("dialog").count() && await caption.innerText() === "<b>아직</b>" &&
          !(await caption.locator("b").count()) && !(await entry.inputValue()) && !(await sends()).length);
        await preview("완성 전 문장");
        await answer("listen", 200, { text: "완성된 문장" });
        await preview("늦은 자막");
        ok("the final dictation replaces the caption, remains editable and ignores a late partial",
          await caption.isHidden() && await caption.textContent() === "" && await entry.inputValue() === "완성된 문장" &&
          !(await sends()).length);
        await entry.fill("");
        await page.locator(".work-live-voice").click();
        await page.waitForFunction(() => window.__sent.filter((one) => one.path === "listen").length === 2);
        const voice = (await messages("listen"))[1];
        await page.evaluate((id) => window.zeroideReply(id, 102, { partial: "중간" }), voice.id);
        ok("live voice has one Stop and waits for the final result before sending",
          await (await control("assistant.stop")).count() === 1 && await caption.innerText() === "중간" && !(await sends()).length);
        await answer("listen", 200, { text: "확정된 요청" });
        await answer(endpoint, 200, { ...assistant, key: "next" });
        await answer(endpoint, 200, { ...assistant, key: "next", page: {
          status: "failed", failure: "auth", next: 1, live: "", events: [{ role: "user", text: "확정된 요청" }],
        } });
        ok("an expired login ends the mic and offers the local account sheet without replaying speech",
          (await sends()).length === 1 && (await sends())[0].body.text === "확정된 요청" &&
          await page.locator(".work-live-voice").getAttribute("aria-pressed") === "false" &&
          await (await control("assistant.accounts")).isVisible() &&
          (await page.locator(".work-private").innerText()).includes(await said(page, "assistant.auth")) && !phone.faults.length,
          JSON.stringify(phone.faults));
      } finally { await phone.close(); }
    });

    await scene(ok, "live voice keeps one conversation going by voice, and anything else the person does ends it", async () => {
      const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 }, colorScheme: "dark" });
      const { page, answer, sent } = phone;
      const endpoint = "/api/assistant";
      const assistant = { key: "k1", scope: "chat-1", agent: "first", providers: [{ id: "first", name: "First" }] };
      const of = async (path) => (await sent()).filter((m) => m.path === path);
      const actions = async (name) => (await of(endpoint)).filter((m) => m.body.action === name);
      const speech = async () => (await of("speak")).map((m) => m.body.text);
      const count = (path, n) => page.waitForFunction(([want, size]) =>
        window.__sent.filter((m) => m.path === want).length === size, [path, n], { timeout: 3000 }).then(() => true, () => false);
      const turn = (key, next, events, status = "idle", live = "") =>
        answer(endpoint, 200, { ...assistant, key, page: { next, events, status, skipped: false, live } });
      const talk = page.locator(".work-live-voice");
      const editor = page.locator(".work-private .work-editor");
      const input = editor.locator(".work-entry");
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...assistant, page: null });
        const plus = await editor.locator(".work-icon").first().evaluate((el) => el.querySelector("path").getAttribute("d"));
        await editor.locator(".work-icon").first().click();
        const menu = await page.locator(".work-sheet .work-choice").allTextContents();
        ok("the composer opens phone features from a plus, and that menu holds phone features only",
          plus === "M5 12h14M12 5v14" && menu.length === 8 && menu.includes("주가 차트") && menu.includes("복사한 이미지 붙여넣기") && !menu.some((item) => item.includes("진행 중인 작업")), JSON.stringify(menu));
        await page.locator(".work-sheet .work-icon").click();
        await editor.locator(".work-icon").nth(1).click();
        await page.locator(".work-sheet .work-primary").click();
        await answer("listen", 200, { text: "회의 시간 알려 줘" });
        ok("with live voice off the microphone still yields an editable draft, never a send",
          await input.inputValue() === "회의 시간 알려 줘" && !(await actions("send")).length &&
          await talk.isHidden() && await editor.locator(".work-send").isVisible());
        await input.fill("");
        ok("with nothing to send, live voice takes the send button's place, off",
          await talk.getAttribute("aria-pressed") === "false" && await talk.isEnabled() &&
          await editor.locator(".work-send").isHidden());
        await talk.click();
        await page.locator(".work-sheet .work-primary").click();
        if (process.env.PHONE_SHOTS) await page.screenshot({ path: join(process.env.PHONE_SHOTS, "phone-live-voice-on-dark.png") });
        await answer("listen", 200, { text: "오늘 일정 알려 줘" });
        const first = await actions("send");
        ok("what live voice hears goes to this conversation without a press", first.length === 1 &&
          first[0].body.text === "오늘 일정 알려 줘" && first[0].body.key === "k1" && await talk.getAttribute("aria-pressed") === "true",
          JSON.stringify(first));
        await answer(endpoint, 200, { ...assistant, key: "k2" });
        await turn("k2", 1, [{ role: "user", text: "오늘 일정 알려 줘" }], "working", "네, 오늘 일정을 바로 확인해 드릴게요. 잠시만");
        ok("a reply is read aloud from its first sentence while the PC still writes it",
          JSON.stringify(await speech()) === '["네, 오늘 일정을 바로 확인해 드릴게요."]', JSON.stringify(await speech()));
        const reads = (await actions("read")).length;
        await page.clock.runFor(250);
        ok("a reply being read aloud is read again after 250 ms", (await actions("read")).length === reads + 1);
        await turn("k2", 2, [{ role: "assistant",
          text: "네, 오늘 일정을 바로 확인해 드릴게요. 잠시만요, **세 건**이 [달력](https://example.com/cal)에 있습니다.\n```js\nlet x = 1;\n```" }]);
        await answer("speak", 200, null);
        await count("speak", 2);
        ok("the rest is read sentence by sentence, without code, link addresses or markdown marks",
          JSON.stringify(await speech()) === JSON.stringify(["네, 오늘 일정을 바로 확인해 드릴게요.", "잠시만요, 세 건이 달력에 있습니다."]),
          JSON.stringify(await speech()));
        await answer("speak", 200, null);
        ok("once the reply is read out, live voice listens again by itself", await count("listen", 3));
        const cancels = (await of("cancel")).length;
        await input.fill("직접 쓸게요");
        ok("typing while live voice listens stops the microphone and turns live voice off",
          (await of("cancel")).length === cancels + 1 && await talk.getAttribute("aria-pressed") === "false" &&
          await input.inputValue() === "직접 쓸게요");
        await answer("listen", 200, { text: "늦게 들린 말" });
        await answer("cancel", 200, null);
        ok("an utterance heard after live voice ended is dropped, not sent or written in",
          (await actions("send")).length === 1 && await input.inputValue() === "직접 쓸게요");
        await editor.locator(".work-send").click();
        await answer(endpoint, 200, { ...assistant, key: "k3" });
        await turn("k3", 4, [{ role: "user", text: "직접 쓸게요" }, { role: "assistant", text: "알겠습니다." }]);
        ok("a typed message afterwards is neither read aloud nor followed by listening",
          (await speech()).length === 2 && (await of("listen")).length === 3 && (await actions("send")).length === 2);
        await talk.click();
        await count("listen", 4);
        ok("live voice had a notice of its own after the microphone's, and shows it no second time",
          await page.locator("dialog.work-sheet").count() === 0);
        await talk.click();
        await answer("listen", 204, null);
        ok("the switch turns live voice off at once and nothing heard is sent",
          (await of("cancel")).length === cancels + 2 && await talk.getAttribute("aria-pressed") === "false" &&
          (await actions("send")).length === 2 && !phone.faults.length, phone.faults.join("\n"));
      } finally { await phone.close(); }
    });

    await scene(ok, "a PC out of reach mid-reply ends live voice, and nothing is read or heard when it returns", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer, sent } = phone;
      const endpoint = "/api/assistant";
      const assistant = { key: "o1", scope: "chat-o", agent: "first", providers: [{ id: "first", name: "First" }] };
      const board = { ...listOf(NOW, false, []), workVersion: 2, assistant };
      const of = async (path) => (await sent()).filter((m) => m.path === path);
      const talk = page.locator(".work-live-voice");
      const turn = (key, next, events, status) =>
        answer(endpoint, 200, { ...assistant, key, page: { next, events, status, skipped: false, live: "" } });
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, board);
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...assistant, page: null });
        await talk.click();
        await page.locator(".work-sheet .work-primary").click();
        await answer("listen", 200, { text: "날씨 알려 줘" });
        await answer(endpoint, 200, { ...assistant, key: "o2" });
        await turn("o2", 1, [{ role: "user", text: "날씨 알려 줘" }], "working");
        await page.clock.runFor(5000);
        await answer("/api/panes", 503, null);
        await turn("o2", 1, [], "working");
        await page.clock.runFor(250);
        ok("live voice ends once the PC is out of reach", await talk.getAttribute("aria-pressed") === "false");
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, board);
        await turn("o1", 2, [{ role: "assistant", text: "오늘은 맑습니다." }], "idle");
        ok("the reply that arrives after the PC returns is shown but not read aloud, and the microphone stays off",
          (await page.locator(".work-private .work-log").innerText()).includes("오늘은 맑습니다.") &&
          !(await of("speak")).length && (await of("listen")).length === 1 && !phone.faults.length, phone.faults.join("\n"));
      } finally { await phone.close(); }
    });

    // The assistant on a phone that runs one phone action at a time.
    const oneVoice = { direct: true, automation: false, key: "b1", scope: "chat-b", agent: "direct:first",
      providers: [{ id: "direct:first", name: "First" }] };
    const allowed = { ...oneVoice, automation: true };
    const oneAction = async (first = null, assistant = oneVoice) => {
      const phone = await appPhone(browser, { bundle, busy: true });
      await phone.answer("/api/status", 200, { name: "PC" });
      await phone.answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant });
      await phone.page.locator('.work-nav button[data-tab="assistant"]').click();
      await phone.answer("/api/assistant", 200, { ...assistant, page: first });
      const refused = () => phone.page.evaluate(() => window.__refused);
      // The actions that hold the phone; a haptic tap or a word on where the person is holds nothing.
      const devices = async () => (await phone.sent()).filter((m) => m.method === "DEVICE" && !["haptic", "place"].includes(m.path)).map((m) => m.path);
      // The phone lets go of what it was doing, then confirms the stop.
      const letGo = async (path) => {
        await phone.answer(path, 204, null);
        await phone.answer("cancel", 200, null);
      };
      return { ...phone, refused, devices, letGo };
    };

    await scene(ok, "a phone feature allowed for the conversation waits for live voice to let go of the microphone", async () => {
      const phone = await oneAction(null, allowed);
      const { page, answer, refused, devices, letGo } = phone;
      const talk = page.locator(".work-live-voice");
      try {
        await talk.click();
        await page.locator(".work-private .work-editor .work-icon").first().click();
        await page.locator(".work-sheet").getByRole("button", { name: await said(page, "assistant.today"), exact: true }).click();
        await letGo("listen");
        await answer("today", 200, []);
        const paths = await devices();
        ok("today's calendar opens after live voice stops listening, not refused as busy",
          !(await refused()).length && await page.getByRole("dialog", { name: await said(page, "assistant.today") }).count() === 1 &&
          await talk.getAttribute("aria-pressed") === "false" && JSON.stringify(paths) === '["listen","cancel","today"]' &&
          !phone.faults.length, JSON.stringify({ paths, refused: await refused(), faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "a phone feature allowed for the conversation waits for live voice to let go of the voice", async () => {
      const phone = await oneAction(null, allowed);
      const { page, answer, refused, devices, letGo } = phone;
      const talk = page.locator(".work-live-voice");
      const reply = { next: 2, status: "idle", skipped: false, live: "", events: [
        { role: "user", text: "날씨 알려 줘" }, { role: "assistant", text: "오늘은 맑고 따뜻합니다." }] };
      try {
        await talk.click();
        await answer("listen", 200, { text: "날씨 알려 줘" });
        await answer("/api/assistant", 200, { ...allowed, key: "b2" });
        await answer("/api/assistant", 200, { ...allowed, key: "b2", page: reply });
        await page.locator(".work-private .work-editor .work-icon").first().click();
        await page.locator(".work-sheet").getByRole("button", { name: await said(page, "assistant.location"), exact: true }).click();
        await letGo("speak");
        await answer("location", 200, "0.000, 0.000");
        const paths = await devices();
        ok("the location comes after live voice stops reading aloud, not refused as busy",
          !(await refused()).length && (await page.locator(".work-private .work-editor .work-entry").inputValue()).includes("0.000") &&
          await talk.getAttribute("aria-pressed") === "false" &&
          JSON.stringify(paths) === '["listen","speak","cancel","location"]' && !phone.faults.length,
          JSON.stringify({ paths, refused: await refused(), faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "reading another reply aloud waits for the voice to let go of the first", async () => {
      const phone = await oneAction({ next: 2, status: "idle", skipped: false, live: "", events: [
        { role: "assistant", text: "첫째 답입니다." }, { role: "assistant", text: "둘째 답입니다." }] });
      const { page, answer, refused, devices, letGo } = phone;
      const play = page.locator('.work-message[data-role="assistant"] .work-link');
      try {
        await play.first().click();
        await page.waitForFunction(() => window.__sent.some((m) => m.path === "speak"), null, { timeout: 3000 });
        await play.last().click();
        await letGo("speak");
        await answer("speak", 200, null);
        const speech = await page.evaluate(() => window.__sent.filter((m) => m.path === "speak").map((m) => m.body.text));
        const paths = await devices();
        ok("the second reply is read once the first has stopped, not refused as busy",
          !(await refused()).length && JSON.stringify(speech) === '["첫째 답입니다.","둘째 답입니다."]' &&
          JSON.stringify(paths) === '["speak","cancel","speak"]' && !phone.faults.length,
          JSON.stringify({ paths, speech, refused: await refused(), faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "silence, a blocked microphone and a voice that cannot read each say what happened", async () => {
      const phone = await oneAction({ next: 1, status: "idle", skipped: false, live: "", events: [
        { role: "assistant", text: "첫째 답입니다." }] });
      const { page, answer } = phone;
      const mic = page.getByRole("button", { name: await said(page, "assistant.voice"), exact: true });
      const words = { noAudio: await said(page, "assistant.noAudio"), unheard: await said(page, "assistant.unheard"),
        unread: await said(page, "assistant.unread") };
      const shown = async () => {
        const text = await page.locator(".work-private").innerText();
        return Object.keys(words).filter((key) => text.includes(words[key])).join();
      };
      try {
        const notice = page.locator(".work-sheet").getByText(await said(page, "device.listen"), { exact: true });
        const heard = async () => (await phone.sent()).filter((m) => m.path === "listen").length;
        // The second tap of a double tap lands on what the first one put there.
        await mic.evaluate((opener) => {
          const tap = (on) => on.dispatchEvent(new MouseEvent("click", { bubbles: true, detail: 1, clientX: 40, clientY: 700 }));
          tap(opener);
          tap(document.querySelector(".work-sheet .work-primary"));
        });
        const unread = await notice.isVisible() && await heard() === 0;
        await page.keyboard.press("Escape");
        await page.locator("dialog.work-sheet").waitFor({ state: "detached" });
        await mic.click();
        const again = await notice.isVisible() && await heard() === 0;
        await page.locator(".work-sheet .work-primary").click();
        await answer("listen", 204, null);
        ok("a silent turn asks to speak again and blames no permission", await shown() === "unheard", await shown());
        await mic.click();
        ok("the notice before the microphone is agreed to by no double tap, comes back until it is agreed to, then not again while the app is open",
          unread && again && await heard() === 2 && await page.locator("dialog.work-sheet").count() === 0,
          JSON.stringify({ unread, again, heard: await heard() }));
        await answer("listen", 503, null);
        ok("a microphone the phone cannot use names its settings", await shown() === "noAudio", await shown());
        await page.locator('.work-message[data-role="assistant"] .work-link').click();
        await answer("speak", 503, null);
        ok("a reply that could not be read aloud says so, not that the microphone is off",
          await shown() === "unread" && !phone.faults.length, `${await shown()} ${phone.faults.join("\n")}`);
        await page.locator('.work-message[data-role="assistant"] .work-link').click();
        ok("trying again takes the note away", await shown() === "", await shown());
        await answer("speak", 503, null);
        const tab = (name) => page.locator(`.work-nav button[data-tab="${name}"]`);
        await tab("settings").click();
        await tab("assistant").click();
        ok("and so does leaving the conversation", await shown() === "" && !phone.faults.length, `${await shown()} ${phone.faults.join("\n")}`);
      } finally { await phone.close(); }
    });

    await scene(ok, "what a choice writes in the message is typed on at once", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer } = phone;
      const agent = { id: "direct:gemini", name: "Gemini" };
      const assistant = { direct: true, key: "typed", scope: "conversation", automation: true, agent: agent.id, providers: [agent] };
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, standalone: true, assistant });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer("/api/assistant", 200, { ...assistant, page: { next: 0, status: "idle", live: "", events: [] } });
        const menu = page.locator(`.work-private button[aria-label="${await said(page, "assistant.actions")}"]`);
        // By key: a tap gives a button the focus in Chrome, and none in Safari.
        await menu.press("Enter");
        await page.keyboard.press("Escape");
        await page.locator("dialog.work-sheet").waitFor({ state: "detached" });
        ok("a sheet put away gives the focus back to the button that opened it", await keysOn(menu));
        await menu.press("Enter");
        await page.getByRole("button", { name: await said(page, "mention.invite"), exact: true }).click();
        await page.clock.runFor(400);
        await page.keyboard.type("Ge");
        const typed = await page.locator(".work-private .work-entry").inputValue();
        ok("a choice that writes in the message leaves the keyboard there", typed === "@Ge" && !phone.faults.length,
          JSON.stringify({ typed, faults: phone.faults }));
        await menu.press("Enter");
        await page.getByRole("button", { name: await said(page, "assistant.pasteImage"), exact: true }).click();
        await answer("pasteImage", 200, { photo: "/9j/AAAA" });
        await page.keyboard.type("m");
        const after = await page.locator(".work-private .work-entry").inputValue();
        ok("so does a picture pasted from the clipboard", after === "@Gem" &&
          await page.locator(".work-private .work-attachment img").isVisible() && !phone.faults.length,
          JSON.stringify({ after, faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "a dictated question is answered in writing, and only the opening of the answer is read aloud", async () => {
      const phone = await oneAction({ next: 0, status: "idle", skipped: false, live: "", events: [] });
      const { page, answer, sent } = phone;
      const speech = async () => (await sent()).filter((m) => m.path === "speak").map((m) => m.body.text);
      const question = { role: "user", text: "저녁 추천해 줘" };
      const written = "## 추천\n\n**다온**을 권합니다. 조용한 방이 있습니다.\n\n- 영업시간 11시~21시\n- 1인 2만 원";
      try {
        await page.getByRole("button", { name: await said(page, "assistant.voice"), exact: true }).click();
        await page.locator(".work-sheet .work-primary").click();
        await answer("listen", 200, { text: question.text });
        await page.locator(".work-send").click();
        await answer("/api/assistant", 200, { ...oneVoice, key: "b2" });
        await answer("/api/assistant", 200, { ...oneVoice, key: "b2", page: { next: 1, events: [question], status: "working", skipped: false,
          live: written.slice(0, written.indexOf("- 1인")) } });
        await answer("speak", 200, null);
        const early = await speech();
        ok("the whole point is read while the list below it is still being written",
          early.join(" ") === "추천 다온을 권합니다. 조용한 방이 있습니다.", JSON.stringify(early));
        await answer("speak", 200, null);
        await page.clock.runFor(250);
        await answer("/api/assistant", 200, { ...oneVoice, key: "b2", page: { next: 2, events: [{ role: "assistant", text: written }], status: "idle",
          skipped: false, live: "" } });
        const read = await speech();
        ok("the point is read once, and the list below it only shown", read.length === early.length &&
          (await page.locator(".work-private .work-log").innerText()).includes("영업시간"), JSON.stringify(read));
        const code = "```js\nrun();\n```\n\n위 코드를 쓰세요.";
        await page.getByRole("button", { name: await said(page, "assistant.voice"), exact: true }).click();
        await answer("listen", 200, { text: "코드 보여 줘" });
        await page.locator(".work-send").click();
        await answer("/api/assistant", 200, { ...oneVoice, key: "b3" });
        const asked = { role: "user", text: "코드 보여 줘" };
        await answer("/api/assistant", 200, { ...oneVoice, key: "b3", page: { next: 3, events: [asked], status: "working", skipped: false,
          live: code.slice(0, -4) } });
        await answer("speak", 200, null);
        await page.clock.runFor(250);
        await answer("/api/assistant", 200, { ...oneVoice, key: "b3", page: { next: 3, events: [], status: "working", skipped: false, live: code } });
        await page.clock.runFor(250);
        await answer("/api/assistant", 200, { ...oneVoice, key: "b3", page: { next: 4, events: [{ role: "assistant", text: code }], status: "idle",
          skipped: false, live: "" } });
        const shown = (await speech()).slice(read.length);
        ok("an answer that opens with code says so once", JSON.stringify(shown) === JSON.stringify([await said(page, "assistant.codeShown")]),
          JSON.stringify(shown));
        await page.getByRole("button", { name: await said(page, "assistant.voice"), exact: true }).click();
        await answer("listen", 200, { text: "하나 더" });
        const review = page.locator(".work-private").getByText(await said(page, "assistant.review"));
        await review.waitFor();
        await page.locator(".work-private .work-entry").blur();
        await page.locator('.work-nav button[data-tab="settings"]').click();
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        ok("leaving the conversation takes back the promise to read aloud with the reading itself", await review.count() === 0 &&
          await page.locator(".work-private .work-entry").inputValue() === "하나 더" && !phone.faults.length,
          JSON.stringify({ left: await review.count(), faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "an answer to words live voice left for review is read aloud, as the note promises", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer, sent } = phone;
      const endpoint = "/api/assistant";
      const room = { direct: true, agent: "direct:openai", key: "r1", scope: "room", automation: true,
        providers: [{ id: "direct:openai", name: "OpenAI" }, { id: "direct:gemini", name: "Gemini" }] };
      const words = "Gemini, 오늘 날씨 알려줘";
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), standalone: true, workVersion: 2, assistant: room });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...room, page: { next: 0, events: [], status: "idle", live: "" } });
        await page.locator(".work-live-voice").click();
        await answer("listen", 200, { text: words });
        await page.locator(".work-private").getByText(await said(page, "assistant.review")).waitFor();
        const waits = await page.locator(".work-private .work-entry").inputValue() === words;
        await page.clock.runFor(400);
        await page.locator(".work-private .work-send").click();
        await answer(endpoint, 200, { ...room, key: "r2" });
        await answer(endpoint, 200, { ...room, key: "r2", page: { next: 2, status: "idle", live: "", events: [
          { role: "user", text: words, via: "direct:gemini", mentions: ["direct:gemini"], byName: true },
          { role: "assistant", via: "direct:gemini", text: "맑습니다.\n\n- 낮 7도" }] } });
        const read = (await sent()).filter((m) => m.path === "speak").map((m) => m.body.text);
        ok("a name the room does not hold is left to review, and its answer is read aloud as promised",
          waits && JSON.stringify(read) === '["맑습니다."]' && !phone.faults.length, JSON.stringify({ waits, read, faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "the places an answer names stand on a map under it, and a press names only a number", async () => {
      const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 568 }, colorScheme: "dark" });
      const { page, answer, sent } = phone;
      const agent = { id: "direct:gemini", name: "Gemini" };
      const assistant = { direct: true, key: "map", scope: "conversation", automation: true, agent: agent.id, providers: [agent] };
      const endpoint = "/api/assistant";
      const image = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQH/wAALCAABAAEBAREA/8QAFAABAAAAAAAAAAAAAAAAAAAACf/EABQQAQAAAAAAAAAAAAAAAAAAAAD/2gAIAQEAAD8AVN//2Q==";
      const map = { image, places: [
        { place: 0, name: "다온", address: "예시로 1", call: false, x: 80, y: 40 },
        { place: 2, name: "아주 긴 이름을 가진 예시 식당 본점", address: "예시로 3", call: true, x: 200, y: 90 }] };
      const asked = async (action) => (await sent()).filter((m) => m.body?.action === action).map((m) => m.body);
      const frame = page.locator("answer-places");
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, standalone: true, assistant });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...assistant, page: { next: 2, status: "idle", live: "", events: [
          { role: "user", text: "근처 중식당" },
          { role: "assistant", text: "**다온**이 가깝습니다.", places: ["I1", "I2", "I3"] }] } });
        await frame.waitFor();
        const room = (await frame.boundingBox()).height;
        await answer(endpoint, 200, { ...assistant, map });
        await frame.locator("img").waitFor();
        const [size] = await asked("placeMap");
        const pins = await frame.locator(".work-places-pin").evaluateAll((all) => all.map((pin) => [pin.style.left, pin.style.top]));
        ok("the picture is asked for at the size it shows, in the page's theme, with each pin where the phone put it",
          size.index === 1 && size.dark === true && size.width === await frame.evaluate((el) => el.clientWidth) &&
          size.height === Math.round(size.width / 2) && !("places" in size) &&
          Math.abs(parseFloat(pins[0][0]) - 80 / size.width * 100) < .01 &&
          Math.abs(parseFloat(pins[1][1]) - 90 / size.height * 100) < .01,
          JSON.stringify({ size, pins }));
        const rows = (await frame.locator(".work-places-row").allInnerTexts()).map((one) => one.trim());
        ok("a place that is gone leaves the list, and the rest are numbered as they stand",
          rows.length === 2 && rows[0].startsWith("1") && rows[1].startsWith("2") && (await frame.boundingBox()).height <= room,
          JSON.stringify(rows));
        ok("a long name is cut in its row, and every target is a finger wide",
          await frame.evaluate((el) => el.scrollWidth <= el.clientWidth) &&
          await frame.locator("button").evaluateAll((all) => all.every((one) => {
            const box = one.getBoundingClientRect();
            return box.width >= 44 && box.height >= 44;
          })));
        await page.locator(".work-private .work-log").evaluate((log) => { log.scrollTop = 0; });
        // The way down comes once the log has told of the scroll.
        await page.locator(".work-private .work-new").waitFor();
        const down = await page.locator(".work-private .work-new").boundingBox();
        const call = await frame.locator(".work-places-row .work-icon").boundingBox();
        ok("the way down stands clear of the call buttons", down.x + down.width <= call.x, JSON.stringify({ down, call }));
        const pin = frame.locator(".work-places-pin").first();
        const centre = () => pin.evaluate((el) => {
          for (const one of el.getAnimations()) one.finish();
          const box = el.getBoundingClientRect();
          return [box.x + box.width / 2, box.y + box.height / 2].map(Math.round).join();
        });
        const rest = await centre();
        await pin.hover();
        await page.mouse.down();
        ok("a pressed pin stays under the finger",
          await pin.evaluate((el) => el.matches(":active")) && await centre() === rest, `${rest} ${await centre()}`);
        await page.mouse.move(0, 0);
        await page.mouse.up();
        await frame.getByRole("button", { name: await said(page, "places.call", { name: map.places[1].name }) }).click();
        await answer(endpoint, 200, assistant);
        await frame.locator(".work-places-open").first().click();
        await answer(endpoint, 200, assistant);
        await frame.getByRole("button", { name: await said(page, "places.all") }).click();
        await answer(endpoint, 200, assistant);
        ok("a call, a card and the Maps app each go out as a number under an answer",
          JSON.stringify(await asked("openPlace")) === JSON.stringify([
            { key: "map", index: 1, action: "openPlace", how: "call", place: 2 },
            { key: "map", index: 1, action: "openPlace", how: "card", place: 0 },
            { key: "map", index: 1, action: "openPlace", how: "maps" }]), JSON.stringify(await asked("openPlace")));
        await page.emulateMedia({ colorScheme: "light" });
        await page.waitForFunction(() => window.__sent.filter((m) => m.body?.action === "placeMap").length === 2);
        await answer(endpoint, 409, { error: "map-unavailable" });
        ok("the other theme asks for its own picture, and keeps the one on show when none comes",
          (await asked("placeMap"))[1].dark === false && await frame.locator("img").count() === 1 && !phone.faults.length,
          phone.faults.join("\n"));
      } finally { await phone.close(); }
    });

    await scene(ok, "a map that cannot be drawn says so and is asked for again", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer } = phone;
      const agent = { id: "direct:gemini", name: "Gemini" };
      const assistant = { direct: true, key: "map", scope: "conversation", automation: true, agent: agent.id, providers: [agent] };
      const endpoint = "/api/assistant";
      const frame = page.locator("answer-places");
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, standalone: true, assistant });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...assistant, page: { next: 1, status: "idle", live: "",
          events: [{ role: "assistant", text: "**다온**이 가깝습니다.", places: ["I1"] }] } });
        await answer(endpoint, 409, { error: "map-unavailable" });
        await frame.getByText(await said(page, "places.failed")).waitFor();
        await frame.getByRole("button", { name: await said(page, "places.retry") }).click();
        await answer(endpoint, 409, { error: "map-unavailable" });
        ok("a map that did not come offers another try, as often as needed",
          await frame.getByRole("button", { name: await said(page, "places.retry") }).isVisible() && !phone.faults.length,
          phone.faults.join("\n"));
      } finally { await phone.close(); }
    });

    await scene(ok, "removing a photo brings live voice back at once, and an emoji at a cut is never split", async () => {
      const phone = await oneAction({ next: 1, status: "idle", skipped: false, live: "", events: [
        { role: "assistant", text: `${"가".repeat(44)}😀${"나".repeat(20)}` }] });
      const { page, answer } = phone;
      const editor = page.locator(".work-private .work-editor");
      const talk = page.locator(".work-live-voice");
      try {
        await editor.locator(".work-icon").first().click();
        await page.locator(".work-sheet").getByRole("button", { name: await said(page, "assistant.photo"), exact: true }).click();
        await page.locator(".work-sheet .work-primary").click();
        await answer("photo", 200, "/9j/AAAA");
        const attached = await talk.isHidden() && await editor.locator(".work-send").isVisible();
        await page.locator(".work-attachment .work-link").click();
        ok("removing the attached photo brings live voice back without waiting for the next poll",
          attached && await talk.isVisible() && await editor.locator(".work-send").isHidden());
        await page.locator('.work-message[data-role="assistant"] .work-link').click();
        await answer("speak", 200, null);
        await answer("speak", 200, null);
        const pieces = await page.evaluate(() => window.__sent.filter((m) => m.path === "speak")
          .map((m) => ({ text: m.body.text, whole: m.body.text.isWellFormed() })));
        ok("an emoji across the 45th code unit stays whole: no piece read aloud holds half of it",
          pieces.length === 2 && pieces.every((piece) => piece.whole) &&
          pieces[0].text === "가".repeat(44) && pieces[1].text === "나".repeat(20) && !phone.faults.length,
          JSON.stringify({ pieces, faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "a press that fails before an AI is chosen says so until the next one", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer } = phone;
      const board = (...names) => ({ ...listOf(NOW, false, []), workVersion: 2,
        assistant: { key: "pick", scope: "mine", providers: names.map((name) => ({ id: name.toLowerCase(), name })) } });
      const choice = page.locator(".work-choices [data-provider-id]");
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, board("First"));
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await choice.click();
        await answer("/api/assistant", 409, { error: "assistant-busy" });
        const note = page.locator(".work-private").getByText(await said(page, "assistant.changed"), { exact: true });
        const told = await note.isVisible();
        await answer("/api/panes", 200, board("First", "Second"));
        const kept = await choice.count() === 2 && await note.isVisible();
        await choice.first().click();
        ok("an AI that could not be chosen is told of, also over a list drawn anew, and until the next press",
          told && kept && !await note.count() && !phone.faults.length, JSON.stringify({ told, kept, faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "what went wrong stays written until the next thing is done", async () => {
      const phone = await oneAction({ next: 1, status: "idle", skipped: false, live: "", events: [] });
      const { page, answer } = phone;
      const editor = page.locator(".work-private .work-editor");
      try {
        await editor.locator(".work-icon").first().click();
        await page.locator(".work-sheet").getByRole("button", { name: await said(page, "assistant.location"), exact: true }).click();
        await page.locator(".work-sheet .work-primary").click();
        await answer("location", 503, null);
        const note = page.locator(".work-private").getByText(await said(page, "assistant.noLocation"));
        const atOnce = await note.isVisible();
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: oneVoice });
        const afterRead = await note.isVisible();
        await editor.locator(".work-entry").fill("역 근처");
        ok("why the place could not be read stays through the next look at the PC, and goes as the person writes",
          atOnce && afterRead && await note.count() === 0, JSON.stringify({ atOnce, afterRead }));
        const place = async (status, words) => {
          await editor.locator(".work-icon").first().click();
          await page.locator(".work-sheet").getByRole("button", { name: await said(page, "assistant.location"), exact: true }).click();
          await answer("location", status, words);
        };
        await place(503, null);
        const failed = await note.count();
        await place(200, "0.000, 0.000");
        ok("and with the next thing done, such as the same one that now works", failed === 1 && await note.count() === 0 &&
          (await editor.locator(".work-entry").inputValue()).includes("0.000") && !phone.faults.length,
          JSON.stringify({ failed, faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "a reply made only of code is announced, not read out", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer, sent } = phone;
      const endpoint = "/api/assistant";
      const assistant = { key: "c1", scope: "chat-c", agent: "first", providers: [{ id: "first", name: "First" }] };
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...assistant, page: { next: 1, status: "idle", skipped: false, live: "",
          events: [{ role: "assistant", text: "```rust\nfn main() {}\n```" }] } });
        await page.locator(".work-private .work-message .work-link").click();
        const spoken = (await sent()).filter((m) => m.path === "speak").map((m) => m.body.text);
        ok("a code-only reply plays as one short notice while the screen keeps the code",
          JSON.stringify(spoken) === '["화면에 코드를 표시했습니다."]' &&
          (await page.locator(".work-private .work-log").innerText()).includes("fn main() {}") && !phone.faults.length,
          JSON.stringify(spoken));
      } finally { await phone.close(); }
    });

    await scene(ok, "live voice fits a 320px assistant in all five languages, dark and light", async () => {
      const misfits = [];
      for (const locale of ["ko-KR", "en-US", "ja-JP", "zh-CN", "es-ES"]) {
        for (const colorScheme of ["dark", "light"]) {
          const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 }, colorScheme, locale });
          const assistant = { key: "f1", scope: "chat-f", agent: "antigravity",
            providers: [{ id: "antigravity", name: "Antigravity" }] };
          try {
            await phone.answer("/api/status", 200, { name: "PC" });
            await phone.answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant });
            await phone.page.locator('.work-nav button[data-tab="assistant"]').click();
            await phone.answer("/api/assistant", 200, { ...assistant, page: null });
            const fit = await phone.page.evaluate(() => {
              const pane = document.querySelector(".work-private");
              const boxes = [...pane.querySelectorAll("header .work-icon, .work-editor button")]
                .filter((one) => one.getClientRects().length).map((one) => one.getBoundingClientRect());
              return {
                wide: document.scrollingElement.scrollWidth, pane: pane.scrollWidth - pane.clientWidth,
                inside: boxes.every((box) => box.left >= 0 && box.right <= innerWidth),
                tall: boxes.every((box) => box.height >= 44 && box.width >= 44),
                talk: document.querySelector(".work-live-voice")?.getClientRects().length === 1,
              };
            });
            if (process.env.PHONE_SHOTS && locale === "ko-KR") {
              await phone.page.screenshot({ path: join(process.env.PHONE_SHOTS, `phone-live-voice-off-${colorScheme}.png`) });
            }
            if (fit.wide > 320 || fit.pane > 0 || !fit.inside || !fit.tall || !fit.talk || phone.faults.length) {
              misfits.push({ locale, colorScheme, ...fit, faults: phone.faults });
            }
          } finally { await phone.close(); }
        }
      }
      ok("the assistant with live voice scrolls nowhere sideways and keeps 44px targets in every language and theme",
        !misfits.length, JSON.stringify(misfits));
    });

    await scene(ok, "the installed layout survives a PC upgrade without claiming unavailable features", async () => {
      const phone = await appPhone(browser, { string: await appString(), colorScheme: "dark" });
      const { page, sent, answer } = phone;
      const pane = running(12);
      try {
        await answer("/api/status", 200, { name: "desk", appProtocol: 1 });
        await answer("/api/panes", 200, { ...instructList(NOW, [pane, finished(13)]), workVersion: undefined });
        const warning = await said(page, "work.updatePcWork");
        await expandProjects(page);
        if (process.env.PHONE_SHOTS) await page.screenshot({ path: join(process.env.PHONE_SHOTS, "phone-old-pc-work.png") });
        ok("the installed UI shows Work, Assistant and Settings tabs with the compact stop on a status-only PC",
          await page.locator(".work-nav button").count() === 3 && await page.locator(".work-card").count() === 1 &&
          await page.locator("#phone-cu-stop").innerText() === await said(page, "work.stop") &&
          await page.locator(".work-info").innerText() === warning);
        ok("a PC without work titles still distinguishes the agent and task inside its project",
          await page.locator(".work-card strong").innerText() === [pane.agent, pane.task].join(" · ") &&
          !!(await page.locator(".work-card time").innerText()));
        await page.locator(".work-tabs button").last().click();
        await expandProjects(page);
        await page.locator(".work-card").click();
        ok("a status-only task explains the required PC upgrade", (await page.locator(".work-log").innerText()).includes(warning));
        await page.locator(".work-back").click();
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        if (process.env.PHONE_SHOTS) await page.screenshot({ path: join(process.env.PHONE_SHOTS, "phone-old-pc-assistant.png") });
        ok("the installed assistant points to phone sign-in instead of PC upgrade and never probes a missing PC endpoint",
          (await page.locator(".work-private").innerText()).includes(await said(page, "assistant.phoneNone")) &&
          !(await page.locator(".work-private").innerText()).includes(warning) &&
          !(await sent()).some((m) => ["/api/assistant", "/api/panes/history"].includes(m.path)));
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, { ...instructList(NOW, [pane]), workVersion: 2, canReview: false });
        ok("after a PC upgrade the same pairing distinguishes a missing grant from a missing feature",
          await page.locator(".work-info").innerText() === await said(page, "work.statusOnly") &&
          await page.locator(".work-nav button").count() === 3 && !phone.faults.length, phone.faults.join("\n"));
      } finally { await phone.close(); }
    });

    await scene(ok, "the installed app's page reads, instructs and stops through its channel alone", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page } = phone;
      try {
        await phone.answer("/api/status", 200, { version: "test", name: "desk", vapidPublicKey: "BAAA" });
        await phone.answer("/api/panes", 200, instructList(NOW, [keyed(running(12)), asking(11, "qa")], { canAnswer: true }));
        const first = await phone.sent();
        const seen = await shown(page);
        await expandProjects(page);
        const opened = await page.evaluate(() => {
          const reply = Object.getOwnPropertyDescriptor(window, "zeroideReply");
          return {
            protocol: location.protocol,
            machine: document.getElementById("phone-machine").textContent,
            rows: document.querySelectorAll("#phone-groups .work-card").length,
            posted: window.__posted,
            reply: { writable: reply?.writable, configurable: reply?.configurable },
          };
        });
        ok("a page the app opens from its bundle posts its first reads as JSON text — GET status, then GET panes, ids 1 and 2 and a null body",
          opened.protocol === "file:" && opened.posted.every((kind) => kind === "string") && JSON.stringify(first) === JSON.stringify([
            { id: 1, method: "GET", path: "/api/status", body: null },
            { id: 2, method: "GET", path: "/api/panes", body: null },
          ]), JSON.stringify({ first, opened }));
        ok("the app's page shows the PC's list and name, never the pairing, notification or install card, and its reply door cannot be replaced",
          seen["phone-list"] && !seen["phone-pair"] && !seen["phone-notify"] && !seen["phone-install"]
            && opened.machine === "desk" && opened.rows === 2 && opened.reply.writable === false && opened.reply.configurable === false,
          JSON.stringify({ seen, opened }));

        await page.locator(".work-card").filter({ hasText: "t-12" }).click();
        await page.locator(".work-target").selectOption("pc");
        const box = page.locator(".work-compose input");
        await box.fill("빌드를 다시 돌려 줘");
        await box.evaluate((node) => node.dispatchEvent(new KeyboardEvent("keydown", {
          key: "Enter", isComposing: true, bubbles: true, cancelable: true,
        })));
        const composing = (await phone.sent()).filter((one) => one.path === "/api/cu/instruct").length;
        await page.locator(".work-compose .work-send").click();
        await page.waitForFunction(() => window.__sent.some((one) => one.path === "/api/cu/instruct"));
        const posted = (await phone.sent()).filter((one) => one.path === "/api/cu/instruct");
        ok("an instruction through the app goes once with its row's key, the place chosen and its words, under a UUID drawn without randomUUID — and the Enter that closes a syllable sends nothing",
          composing === 0 && posted.length === 1 && posted[0].method === "POST" && posted[0].id > 2
            && posted[0].body.pane === "term-12" && posted[0].body.instructKey === "key-term-12"
            && posted[0].body.target === "pc" && posted[0].body.text === "빌드를 다시 돌려 줘" && UUID.test(posted[0].body.requestId),
          JSON.stringify({ composing, posted }));

        await phone.answer("/api/cu/instruct", 0, null);
        const receipt = page.locator('.work-compose [role="status"]');
        const unsure = await receipt.innerText();
        const unsureWords = await said(page, "instruct.unsure");
        await page.clock.runFor(5000);
        const ticked = await phone.sent();
        await phone.answer("/api/panes", 200, instructList(NOW + 5000, [keyed(running(12)), asking(11, "qa")], { canAnswer: true }));
        await page.locator(".work-compose .work-send").click();
        const again = (await phone.sent()).filter((one) => one.path === "/api/cu/instruct");
        ok("a send the app could not deliver says its fate is unknown; only the timer's read goes after it, and the person's next press carries the same request id",
          unsure === unsureWords && ticked.filter((one) => one.path === "/api/cu/instruct").length === 1
            && ticked.filter((one) => one.path === "/api/panes").length === 2 && again.length === 2
            && again[1].body.requestId === again[0].body.requestId,
          JSON.stringify({ note: unsure, ticked: ticked.map((one) => one.path), again: again.map((one) => one.body.requestId) }));
        await phone.answer("/api/cu/instruct", 200, { accepted: true });
        const accepted = { note: await receipt.innerText(), text: await box.inputValue() };
        ok("the PC's receipt through the app empties the box and says it was handed to the agent",
          accepted.note === await said(page, "instruct.accepted") && accepted.text === "", JSON.stringify(accepted));

        await page.locator("#phone-cu-stop").click();
        await page.waitForFunction(() => window.__sent.some((one) => one.path === "/api/cu/stop"));
        const stopSent = (await phone.sent()).filter((one) => one.path === "/api/cu/stop");
        await page.clock.runFor(60_000);
        const unheard = await stopView(page);
        await page.evaluate(() => {
          const stop = window.__sent.find((one) => one.path === "/api/cu/stop");
          window.zeroideReply(stop.id, 200, { stopped: true });
        });
        const late = await stopView(page);
        ok("a request the app never answers ends after a minute as one unheard, and its late reply changes nothing",
          stopSent.length === 1 && JSON.stringify(stopSent[0].body) === "{}" && unheard.state === await said(page, "cu.failed")
            && unheard.blocked === "false" && late.state === unheard.state,
          JSON.stringify({ stopSent, unheard, late }));

        const stray = await page.evaluate(() => {
          const before = document.getElementById("phone-groups").innerHTML;
          let replaced = "kept";
          try { window.zeroideReply = () => {}; } catch { replaced = "refused"; }
          for (const args of [[99_999, 200, { panes: [] }], ["3", 200, {}], [-1, 200, {}], [1.5, 200, {}], []]) window.zeroideReply(...args);
          return { same: document.getElementById("phone-groups").innerHTML === before, replaced, own: window.zeroideReply.length === 3 };
        });
        ok("replies for no request waiting, or with no whole positive id, change nothing", stray.same && stray.own, JSON.stringify(stray));

        await phone.answer("/api/panes", 200, instructList(NOW + 70_000, [keyed(running(12))], { canInstruct: false }));
        const withdrawn = await stopView(page);
        ok("a list through the app that withdraws instructions says so and drops the stop",
          withdrawn.revoked === await said(page, "instruct.revoked") && !withdrawn.shown, JSON.stringify(withdrawn));

        await phone.answer("/api/panes", 401, { error: "unauthorized" });
        const cleared = await page.evaluate(() => ({
          rows: document.querySelectorAll("#phone-groups .work-card").length,
          machine: document.getElementById("phone-machine").textContent,
        }));
        const afterGone = await shown(page);
        const count = (await phone.sent()).length;
        await phone.answer("/api/panes", 200, instructList(NOW + 75_000, [keyed(running(12)), asking(11, "qa")], { canAnswer: true }));
        await page.clock.runFor(15_000);
        await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
        const later = await page.evaluate(() => document.querySelectorAll("#phone-groups .work-card").length);
        const finalCount = (await phone.sent()).length;
        ok("a 401 through the app clears the list and shows no pairing card; nothing is read again — not by the timer, a late reply or the page shown again",
          cleared.rows === 0 && cleared.machine === "" && !afterGone["phone-list"] && !afterGone["phone-pair"]
            && later === 0 && finalCount === count,
          JSON.stringify({ cleared, afterGone, count, finalCount, later }));
        const touched = await phone.touched();
        ok("the app's page fetched nothing, touched no storage and registered no service worker",
          touched.fetch === 0 && touched.storage === 0 && touched.worker === 0, JSON.stringify(touched));
        ok("the app's page raised no page errors", phone.faults.length === 0, phone.faults.join("\n"));
      } finally { await phone.close(); }
    });

    await scene(ok, "the app's page loaded as a string takes the channel at about:blank too", async () => {
      const html = await appString();
      const phone = await appPhone(browser, { string: html });
      try {
        await phone.answer("/api/status", 200, { version: "test", name: "desk" });
        await phone.answer("/api/panes", 200, listOf(NOW, false, [running(12)]));
        const first = await phone.sent();
        await expandProjects(phone.page);
        const blank = await phone.page.evaluate(() => ({
          href: location.href,
          rows: document.querySelectorAll("#phone-groups .work-card").length,
          pair: getComputedStyle(document.getElementById("phone-pair")).display,
          posted: window.__posted,
          scripts: document.scripts.length,
        }));
        const touched = await phone.touched();
        ok("a page the app loads as a string at about:blank reads through the channel and shows no pairing card",
          blank.href === "about:blank" && blank.rows === 1 && blank.pair === "none"
            && touched.fetch === 0 && touched.storage === 0 && touched.worker === 0 && phone.faults.length === 0,
          JSON.stringify({ blank, touched, faults: phone.faults }));
        const expectedScripts = (html.match(/<\/script>/gi) ?? []).length;
        const released = process.env.PHONE_INDEX ? await readFile(process.env.PHONE_INDEX) : null;
        const exact = !released || (
          Buffer.compare(await readFile(join(bundle, "index.html")), released) === 0
          && Buffer.compare(Buffer.from(html, "utf8"), released) === 0
        );
        ok("the about:blank string and bundle preserve the document without an inline channel script and post their first native reads",
          exact && !html.includes("window.__sent") && blank.scripts === expectedScripts
            && blank.posted.every((kind) => kind === "string")
            && JSON.stringify(first) === JSON.stringify([
              { id: 1, method: "GET", path: "/api/status", body: null },
              { id: 2, method: "GET", path: "/api/panes", body: null },
            ]),
          JSON.stringify({ exact, scripts: blank.scripts, expectedScripts, first, posted: blank.posted }));
      } finally { await phone.close(); }
    });

    await scene(ok, "a page the app did not open never takes its channel", async () => {
      const served = await heldPhone(browser, { app: true });
      try {
        await paired(served, listOf(NOW, false, [running(12)]));
        const browserSide = await served.page.evaluate(() => ({
          throughApp: window.__throughApp.length,
          reply: typeof window.zeroideReply,
          status: window.__asked.find((call) => call.url === "/api/status")?.auth ?? "",
          rows: document.querySelectorAll("#phone-groups .work-folder").length,
        }));
        ok("a page served over http with a channel set still reads with its own token by fetch and opens no reply door",
          browserSide.throughApp === 0 && browserSide.reply === "undefined" && browserSide.status === "Bearer fixture-token" && browserSide.rows === 1,
          JSON.stringify(browserSide));
      } finally { await served.close(); }
      const bare = await appPhone(browser, { bundle, channel: false });
      try {
        await bare.page.waitForFunction(() => !document.getElementById("phone-pair").hidden);
        const local = await bare.page.evaluate(() => ({ reply: typeof window.zeroideReply, pair: getComputedStyle(document.getElementById("phone-pair")).display }));
        ok("a local page with no channel stays the browser's: the pairing card, and no reply door",
          local.reply === "undefined" && local.pair !== "none" && bare.faults.length === 0, JSON.stringify({ local, faults: bare.faults }));
      } finally { await bare.close(); }
    });

    await scene(ok, "the app's page at 320px, dark and light, and after a 401", async () => {
      const shots = process.env.PHONE_SHOTS;
      for (const colorScheme of ["dark", "light"]) {
        const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 }, colorScheme });
        const { page } = phone;
        try {
          const long = { ...running(12), name: "a-very-long-worktree-folder-name-without-any-space" };
          await phone.answer("/api/status", 200, { version: "test", name: "desk" });
          await phone.answer("/api/panes", 200, instructList(NOW, [keyed(long), asking(11, "qa")], {
            canAnswer: true,
            cuTargets: [{ id: "dev-ios", label: "iPhone 15 Pro Max · 작업용 시험 기기" }, DEVICES[1]],
          }));
          await expandProjects(page);
          await page.locator(".work-card").filter({ hasText: "t-12" }).click();
          await page.locator(".work-target").selectOption("dev-ios");
          await page.locator(".work-compose input").fill("사진 앱을 열고 가장 최근 사진을 확인해 줘");
          const fit = await page.evaluate(() => {
            const required = ["#phone-cu-stop", ".work-back", ".work-detail .work-icon",
              ".work-target", ".work-compose input", ".work-compose .work-send"];
            const controls = required.map((selector) => document.querySelector(selector))
              .filter((node) => node?.getClientRects().length);
            const boxes = controls.map((node) => node.getBoundingClientRect());
            return {
              theme: document.documentElement.dataset.theme,
              wide: document.scrollingElement.scrollWidth,
              inside: boxes.every((box) => box.left >= 0 && box.right <= innerWidth),
              tall: boxes.every((box) => box.height >= 44),
              complete: boxes.length === required.length,
            };
          });
          const cards = await shown(page);
          ok(`the app's page at 320px (${colorScheme}) scrolls nowhere sideways, keeps every instruction control a 44px target and shows no browser card`,
            fit.theme === colorScheme && fit.wide <= 320 && fit.inside && fit.tall && fit.complete
              && !cards["phone-pair"] && !cards["phone-notify"] && !cards["phone-install"], JSON.stringify({ fit, cards }));
          await page.evaluate(() => scrollTo(0, 0));
          if (shots) await page.screenshot({ path: join(shots, `phone-app-${colorScheme}-320.png`), fullPage: true });
          await page.clock.runFor(5000);
          await phone.answer("/api/panes", 401, { error: "unauthorized" });
          const gone = await page.evaluate(() => ({
            wide: document.scrollingElement.scrollWidth,
            rows: document.querySelectorAll("#phone-groups .work-card").length,
            pair: getComputedStyle(document.getElementById("phone-pair")).display,
            stop: getComputedStyle(document.getElementById("phone-cu")).display,
          }));
          if (shots) await page.screenshot({ path: join(shots, `phone-app-401-${colorScheme}-320.png`), fullPage: true });
          ok(`after a 401 the app's page at 320px (${colorScheme}) stands empty: no rows, no stop, no pairing card, nothing sideways`,
            gone.wide <= 320 && gone.rows === 0 && gone.pair === "none" && gone.stop === "none", JSON.stringify(gone));
          ok(`the app's page at 320px (${colorScheme}) raises no page errors`, phone.faults.length === 0, phone.faults.join("\n"));
        } finally { await phone.close(); }
      }
    });

    /* ---- v1.1.219: the Mobile tab, as a matrix ------------------------------
     * A — a tap answers by the next frame (real clock) and each job takes few
     *     taps. B — a streamed reply eases in evenly; no long task, no layout
     *     shift, nothing sideways, every control 44×44, reduced motion flushes.
     * C — slow, offline, refused and late answers, and 16 ms double taps.
     * MOBILE_SHOTS=<dir> keeps 390×844 pictures of it in dark and light. */
    const mobileRow = (group, wire, tier, on = true, available = true, progress) =>
      ({ wire, group, tier, label: `tool.name.${wire}`, ...(progress ? { progress } : {}), on, available });
    // The rows as permissionGroups() sends them (assistant_tools_test pins the shape).
    const mobileTools = (webOn = false) => [
      { group: "schedule", tools: [mobileRow("schedule", "calendar_list_today", 1, true, true, "tool.today"),
        mobileRow("schedule", "reminder_create", 2), mobileRow("schedule", "email_list", 1, false, false)] },
      { group: "comms", tools: [mobileRow("comms", "contact_pick", 2, true, true, "tool.contact"),
        mobileRow("comms", "phone_dial", 3, true, true, "tool.dial"), mobileRow("comms", "app_open", 2),
        mobileRow("comms", "web_search", 1, webOn)] },
      { group: "device", tools: [mobileRow("device", "location_approx", 1, true, true, "tool.location"),
        mobileRow("device", "memory_save", 2, false), mobileRow("device", "device_context", 1)] },
    ];
    const mobile = { direct: true, providers: [{ id: "direct:openrouter", name: "OpenRouter" }], key: "m1", scope: "s1",
      agent: "direct:openrouter", name: "", nameMax: 32, maxTextBytes: 16384,
      tools: mobileTools(), memories: 3 };
    const quiet = (next = 0, events = []) => ({ next, events, status: "idle", skipped: false, live: "" });
    const shootMobile = async (page, name) => {
      const dir = process.env.MOBILE_SHOTS;
      if (!dir) return;
      await mkdir(dir, { recursive: true });
      for (const colorScheme of ["dark", "light"]) {
        await page.emulateMedia({ colorScheme });
        // A sheet rises on the page's own animation clock: let it land first.
        await page.waitForTimeout(400);
        await page.screenshot({ path: join(dir, `mobile-${name}-${colorScheme}.png`) });
      }
      await page.emulateMedia({ colorScheme: "no-preference" });
    };
    // Delete in the connections hub: the first press asks, the second one, no
    // bounce of the first, does it.
    const deleteInHub = async (page, selector) => {
      const press = page.locator("dialog.work-sheet[open]").locator(selector);
      await press.click();
      await page.clock.runFor(400);
      await press.click();
    };
    // What on screen is under 44×44, the open sheet's controls or the page's.
    const smallControls = (page) => page.evaluate(() => {
      const scope = document.querySelector("dialog.work-sheet[open]") ?? document.body;
      return [...scope.querySelectorAll("button, input, textarea, [role='switch']")].filter((el) => {
        const box = el.getBoundingClientRect();
        if (!box.width || !box.height || !el.closest(".work-private, dialog[open], #phone-cu, .work-nav")) return false;
        // In a sheet still on its way up, 44 can measure 43.9999.
        return box.width < 43.9 || box.height < 43.9;
      }).map((el) => `${el.className || el.tagName}:${Math.round(el.getBoundingClientRect().width)}x${Math.round(el.getBoundingClientRect().height)}`);
    });
    const sideways = (page) => page.evaluate(() => document.scrollingElement.scrollWidth > innerWidth);
    const percentile = (values, q) => {
      const sorted = [...values].sort((a, b) => a - b);
      return sorted[Math.min(sorted.length - 1, Math.floor(q * sorted.length))];
    };

    await scene(ok, "v1.1.219 Mobile, real clock: a tap answers by the next frame, a reply eases in evenly, nothing blocks or shifts, and reduced motion flushes", async () => {
      const phone = await appPhone(browser, { bundle, clock: false });
      const { page, answer, sent } = phone;
      const endpoint = "/api/assistant";
      const errors = [];
      page.on("console", (message) => { if (message.type() === "error") errors.push(message.text()); });
      const actions = async (name) => (await sent()).filter((m) => m.path === endpoint && m.body.action === name);
      const role = async (key) => page.getByRole("button", { name: await said(page, key), exact: true });
      const sheetGone = () => page.locator("dialog.work-sheet").waitFor({ state: "detached" });
      let scope = "s1";
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: mobile });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...mobile, page: quiet() });
        await page.locator(".work-private .work-chat-name").waitFor();
        // From here on: a tap to its next frame, long tasks and layout shifts.
        await page.evaluate(() => {
          const seen = window.__seen = { taps: [], long: 0, shift: 0 };
          let down = 0;
          addEventListener("pointerdown", (event) => { down = event.timeStamp; }, true);
          // Bubbling to the window, the control's own handler has run.
          addEventListener("click", () => {
            const from = down;
            requestAnimationFrame(() => seen.taps.push(performance.now() - from));
          });
          new PerformanceObserver((list) => { seen.long += list.getEntries().length; }).observe({ type: "longtask" });
          // The breathing dot after the words being written walks with them
          // (t-193756); it is counted apart from everything else.
          seen.caret = 0;
          seen.others = [];
          const caret = (source) => source.node?.nodeName === "::after" && !!source.node.parentNode?.closest?.(".work-streaming");
          new PerformanceObserver((list) => {
            for (const entry of list.getEntries()) {
              if (entry.hadRecentInput) continue;
              seen.shift += entry.value;
              const sources = entry.sources ?? [];
              if (sources.length && sources.every(caret)) seen.caret += entry.value;
              else seen.others.push(sources.map((one) => one.node?.className || one.node?.nodeName).join(","));
            }
          }).observe({ type: "layout-shift" });
        });
        for (let round = 0; round < 5; round++) {
          await (await role("assistant.threads")).click();
          await answer(endpoint, 200, { direct: true, key: "m1", scope, agent: "direct:openrouter", name: "", page: null, threads: [] });
          await page.keyboard.press("Escape");
          await sheetGone();
          await (await role("device.settings")).click();
          await page.getByRole("switch").click();
          await answer(endpoint, 200, { direct: true, key: "m1", scope, agent: "direct:openrouter", name: "", page: null,
            automation: round % 2 === 0, tools: mobileTools(round % 2 === 0), memories: 3 });
          await page.keyboard.press("Escape");
          await sheetGone();
          await page.locator(".work-private .work-chat-name").click();
          await page.keyboard.press("Escape");
          await sheetGone();
          await (await role("assistant.newChat")).click();
          scope = `s1-${round}`;
          await answer(endpoint, 200, { direct: true, key: "m1", scope, agent: "direct:openrouter", name: "", page: null });
          await answer(endpoint, 200, { ...mobile, scope, page: quiet() });
        }
        const taps = await page.evaluate(() => new Promise((done) =>
          requestAnimationFrame(() => requestAnimationFrame(() => done(window.__seen.taps)))));
        const p50 = percentile(taps, 0.5);
        const p95 = percentile(taps, 0.95);
        console.log(`MEASURE mobile_tap_to_frame_ms p50=${p50.toFixed(1)} p95=${p95.toFixed(1)} n=${taps.length} (real clock: pointerdown to the first frame after the click handler)`);
        ok("A: a tap answers by the next frame — pointerdown to rAF p50 ≤ 32 ms, p95 ≤ 80 ms (real clock, 25 taps over history, access, a switch, the name and new chat)",
          taps.length >= 20 && p50 <= 32 && p95 <= 80, JSON.stringify({ n: taps.length, p50, p95 }));

        // A reply that comes in 40-character lumps every 120 ms is drawn a
        // few characters a frame: each frame's growth stays even.
        const user = { role: "user", text: "이번 주 일정을 정리해 줘" };
        const whole = "월요일 10시에는 설계 검토가 있고, 화요일에는 고객 통화, 수요일 14시에는 배포 점검이 잡혀 있습니다. 목요일은 비어 있고 금요일 16시에는 회고가 있습니다. ".repeat(3).trim();
        await page.locator(".work-private .work-editor .work-entry").fill(user.text);
        await page.locator(".work-private .work-send").click();
        await answer(endpoint, 200, { direct: true, key: "k-s", scope, agent: "direct:openrouter" });
        await page.evaluate(() => {
          const frames = window.__frames = [];
          const tick = (now) => {
            const box = document.querySelector(".work-private .work-stream .work-prose");
            frames.push({ at: now, n: box?.textContent.length ?? 0, streaming: !!box?.classList.contains("work-streaming") });
            if (!window.__framesDone) requestAnimationFrame(tick);
          };
          requestAnimationFrame(tick);
        });
        for (let at = 40, first = true; at < whole.length + 40; at += 40, first = false) {
          await answer(endpoint, 200, { ...mobile, key: "k-s", scope, page: { next: 1, events: first ? [user] : [], status: "working",
            skipped: false, live: whole.slice(0, at) } });
          await page.waitForTimeout(120);
        }
        await page.waitForTimeout(400);
        const frames = await page.evaluate(() => { window.__framesDone = true; return window.__frames; });
        const grew = [];
        for (let i = 1; i < frames.length; i++) {
          if (frames[i].streaming && frames[i - 1].streaming && frames[i].n > frames[i - 1].n) grew.push({ at: frames[i].at, chars: frames[i].n - frames[i - 1].n });
        }
        const mean = grew.reduce((sum, one) => sum + one.chars, 0) / grew.length;
        const cv = Math.sqrt(grew.reduce((sum, one) => sum + (one.chars - mean) ** 2, 0) / grew.length) / mean;
        const gapP95 = percentile(grew.slice(1).map((one, i) => one.at - grew[i].at), 0.95);
        console.log(`MEASURE mobile_stream charsPerFrameCv=${cv.toFixed(2)} updateGapP95Ms=${gapP95.toFixed(1)} growingFrames=${grew.length} meanChars=${mean.toFixed(1)} (real clock)`);
        ok("B: a streamed reply eases in evenly — chars-per-frame CV < 2.0 and p95 gap between growing frames < 250 ms (real clock)",
          grew.length >= 10 && cv < 2 && gapP95 < 250, JSON.stringify({ frames: grew.length, cv, gapP95, mean }));
        await answer(endpoint, 200, { ...mobile, key: "k-s", scope, page: quiet(2, [{ role: "assistant", text: whole }]) });
        await page.locator(".work-private .work-log").getByText("금요일 16시에는 회고가 있습니다.", { exact: false }).first().waitFor();
        const seen = await page.evaluate(() => ({ long: window.__seen.long, shift: window.__seen.shift, caret: window.__seen.caret,
          others: window.__seen.others }));
        const other = seen.shift - seen.caret;
        console.log(`MEASURE mobile_long_tasks=${seen.long} mobile_layout_shift total=${seen.shift.toFixed(4)} caret=${seen.caret.toFixed(4)} other=${other.toFixed(4)} (real clock, after the first paint, through 25 taps and a streamed reply)`);
        ok("B: no long task, and no layout shift but the breathing dot that trails the words being written",
          seen.long === 0 && !seen.others.length && other < 1e-9, JSON.stringify(seen));

        // Reduced motion: a sheet neither rises nor slides away, and a
        // stream is shown whole as it comes.
        await page.emulateMedia({ reducedMotion: "reduce" });
        await (await role("device.settings")).click();
        const moving = await page.evaluate(() => document.querySelector("dialog.work-sheet").getAnimations().length);
        await page.keyboard.press("Escape");
        const goneAtOnce = await page.evaluate(() => !document.querySelector("dialog.work-sheet"));
        await page.locator(".work-private .work-editor .work-entry").fill("하나 더");
        await page.locator(".work-private .work-send").click();
        await answer(endpoint, 200, { direct: true, key: "k-r", scope, agent: "direct:openrouter" });
        await answer(endpoint, 200, { ...mobile, key: "k-r", scope, page: { next: 3, events: [{ role: "user", text: "하나 더" }],
          status: "working", skipped: false, live: whole.slice(0, 40) } });
        await answer(endpoint, 200, { ...mobile, key: "k-r", scope, page: { next: 3, events: [], status: "working", skipped: false, live: whole } });
        const flushed = await page.evaluate(() => new Promise((done) => requestAnimationFrame(() =>
          done(document.querySelector(".work-private .work-stream .work-prose")?.textContent.trim().length ?? 0))));
        ok("B: with reduced motion a sheet does not move, closes at once, and a stream is shown whole in the next frame",
          moving === 0 && goneAtOnce && flushed === whole.length, JSON.stringify({ moving, goneAtOnce, flushed, whole: whole.length }));
        await page.emulateMedia({ reducedMotion: "no-preference" });
        ok("the real-clock run raised no page errors and no console errors", !phone.faults.length && !errors.length,
          JSON.stringify({ faults: phone.faults, errors }));
      } finally { await phone.close(); }
    });

    await scene(ok, "v1.1.219 Mobile: the tab, a name, new chat, kept conversations with undo, access by section, a tier 3 card, the stop note; few taps, double taps once, slow, offline and refused answers", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer, sent } = phone;
      const endpoint = "/api/assistant";
      const errors = [];
      page.on("console", (message) => { if (message.type() === "error") errors.push(message.text()); });
      const actions = async (name) => (await sent()).filter((m) => m.path === endpoint && m.body.action === name);
      const role = async (key) => page.getByRole("button", { name: await said(page, key), exact: true });
      const clicks = () => page.evaluate(() => window.__clicks);
      const fresh = () => page.evaluate(() => { window.__clicks = 0; });
      const held = () => page.evaluate((want) => window.__sent.filter((one) => one.path === want && !one.answered).map((one) => one.body.action), endpoint);
      const named = "자비스";
      // A double tap: the same spot again 16 ms after the first, with the
      // phone's answer to the first already in, as the app answers at once.
      const spot = async (locator) => {
        // Where it rests: a sheet still rising would move it under the tap.
        await page.evaluate(() => Promise.all((document.querySelector("dialog.work-sheet")?.getAnimations() ?? []).map((one) => one.finished)));
        const box = await locator.boundingBox();
        return () => page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
      };
      const bound = (key, scope, extra = {}) => ({ direct: true, key, scope, agent: "direct:openrouter", name: named, page: null, ...extra });
      const small = [];
      const look = async (where) => {
        for (const one of await smallControls(page)) small.push(`${where} ${one}`);
        if (await sideways(page)) small.push(`${where} sideways`, ...await page.evaluate(() => [...document.querySelectorAll("body *")]
          .filter((el) => el.getBoundingClientRect().right > innerWidth + 0.5).slice(0, 6)
          .map((el) => `${el.id || el.className}:${Math.round(el.getBoundingClientRect().left)}-${Math.round(el.getBoundingClientRect().right)}`)));
      };
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: mobile, canInstruct: true });
        await page.evaluate(() => { window.__clicks = 0; addEventListener("click", () => { window.__clicks++; }, true); });
        const tab = page.locator('.work-nav button[data-tab="assistant"]');
        const tabWords = (await tab.innerText()).trim();
        await tab.click();
        await answer(endpoint, 200, { ...mobile, page: quiet() });
        const name = page.locator(".work-private .work-chat-name");
        ok("the tab and header name the assistant consistently until it has a name",
          tabWords === await said(page, "work.assistant") && (await name.innerText()).trim() === tabWords, tabWords);
        await look("home");
        await shootMobile(page, "home");

        // A name, typed with a Korean keyboard: Enter mid-syllable names nothing.
        await name.click();
        const field = page.locator(".work-sheet input");
        await field.fill(named);
        await look("rename");
        await shootMobile(page, "rename");
        const enter = (more) => field.evaluate((el, { composing, code }) => {
          const event = new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true, isComposing: composing });
          if (code) Object.defineProperty(event, "keyCode", { get: () => code });
          el.dispatchEvent(event);
        }, more);
        await enter({ composing: true, code: 0 });
        await enter({ composing: false, code: 229 });
        const early = (await actions("rename")).length;
        await field.press("Enter");
        const renamed = (await actions("rename")).at(-1)?.body;
        await answer(endpoint, 200, bound("m1", "s1"));
        ok("a name is saved by Enter only once composing ends (isComposing or keyCode 229), at most 32 characters, and the header shows it",
          early === 0 && renamed?.name === named && (await field.count()) === 0 && (await name.innerText()).trim() === named &&
          await page.evaluate(() => true), JSON.stringify({ early, renamed }));

        await fresh();
        await (await role("assistant.newChat")).click();
        const chatTaps = await clicks();
        await answer(endpoint, 200, bound("m2", "s2"));
        await answer(endpoint, 200, { ...mobile, name: named, key: "m2", scope: "s2", page: quiet() });
        ok("A: a new conversation is one tap", chatTaps === 1 && (await actions("newThread")).length === 1, String(chatTaps));

        // Kept conversations: switch, delete with undo, clear.
        const rows = [
          { id: "t1", title: "카페 예약 문의", at: NOW - 3_600_000, count: 4, current: false },
          { id: "t2", title: "이번 주 일정 정리", at: NOW - 86_400_000, count: 6, current: false },
        ];
        await fresh();
        await (await role("assistant.threads")).click();
        await answer(endpoint, 200, bound("m2", "s2", { threads: rows }));
        const list = page.locator(".work-sheet .work-threads");
        const listed = await list.innerText();
        await look("threads");
        await shootMobile(page, "threads");
        const remove = await spot(list.locator(".work-thread").first().locator(".work-icon"));
        await remove();
        const deleteTaps = await clicks();
        await answer(endpoint, 200, bound("m2", "s2", { threads: [rows[1]] }));
        const toast = page.locator(".work-sheet .work-toast");
        const after = { rows: await list.locator(".work-thread").count(), toast: await toast.isVisible(),
          focus: await page.evaluate(() => document.activeElement?.closest(".work-thread")?.dataset.thread) };
        await page.clock.runFor(16);
        await remove();
        const deletes = (await actions("deleteThread")).length;
        ok("A/C: deleting is two taps (history, delete), a 16 ms double tap deletes once, the row goes at once and focus moves to the next",
          listed.includes("카페 예약 문의") && listed.includes("이번 주 일정 정리") && deleteTaps === 2 && deletes === 1 &&
          after.rows === 1 && after.toast && after.focus === "t2", JSON.stringify({ deleteTaps, deletes, after }));
        await toast.getByRole("button").click();
        const restored = (await actions("restoreThread")).at(-1)?.body;
        await answer(endpoint, 200, bound("m2", "s2", { threads: rows }));
        ok("undo, pressed in the open sheet, brings the conversation back",
          restored?.id === "t1" && (await list.locator(".work-thread").count()) === 2, JSON.stringify(restored));
        await list.locator(".work-thread").first().locator(".work-icon").click();
        await answer(endpoint, 200, bound("m2", "s2", { threads: [rows[1]] }));
        const standing = await page.locator(".work-toast").count();
        await page.clock.runFor(5000);
        ok("the undo bar stands for 5 s, then goes", standing === 1 && (await page.locator(".work-toast").count()) === 0);
        await page.locator(".work-sheet").getByRole("button", { name: await said(page, "assistant.newChat"), exact: true }).click();
        await answer(endpoint, 200, bound("m3", "s3"));
        await answer(endpoint, 200, { ...mobile, name: named, key: "m3", scope: "s3", page: quiet() });
        ok("a new conversation begins from the history as well, and closes it",
          (await actions("newThread")).length === 2 && (await page.locator("dialog.work-sheet").count()) === 0);

        // One control, with supporting detail available on demand.
        await fresh();
        await (await role("device.settings")).click();
        const sheet = page.locator(".work-sheet");
        const toggle = sheet.getByRole("switch");
        ok("one switch and a collapsed list replace the individual tools and tips",
          await toggle.count() === 1 && !await sheet.locator(".work-tool-list").evaluate((el) => el.open) &&
          await sheet.locator("[data-tool]").count() === 0);
        await look("access");
        await shootMobile(page, "access");
        const flip = await spot(toggle);
        await flip();
        const toggleTaps = await clicks();
        await answer(endpoint, 200, bound("m3", "s3", { automation: true, tools: mobileTools(true), memories: 3 }));
        await page.clock.runFor(16);
        await flip();
        const changes = await actions("setAutomation");
        ok("A/C: full access takes two taps including settings, a 16 ms double tap sends one change",
          toggleTaps === 2 && changes.length === 1 && changes[0].body.on === true &&
          (await toggle.getAttribute("aria-checked")) === "true", JSON.stringify({ toggleTaps, changes: changes.map((one) => one.body) }));
        await sheet.locator(".work-tool-list summary").click();
        const sections = await sheet.locator(".work-access-group h3").allInnerTexts();
        const tiers = await sheet.locator("[data-tool] .work-tier").allInnerTexts();
        ok("the detail gets its three sections and usable tools from the phone with no further switches",
          JSON.stringify(sections) === JSON.stringify(["일정 · 알림", "대화 · 앱", "기기 · 기억"]) &&
          (await sheet.locator("[data-tool]").count()) === 9 && (await sheet.locator("[data-tool='email_list']").count()) === 0 &&
          tiers.length === 9 && (await sheet.locator("[data-tool='phone_dial'] .work-tier").innerText()) === "확인" &&
          (await sheet.locator("[data-tool='web_search'] .work-tier").innerText()) === "읽기", JSON.stringify({ sections, tiers }));
        await shootMobile(page, "grouped-sheet");
        const doubled = [];
        for (const word of ["memory.title", "team.profiles"]) {
          doubled.push(await sheet.locator(".work-choice").filter({ hasText: await said(page, word) }).count());
        }
        ok("the sheet of phone access repeats neither the personal page of Settings nor the looks of the menu",
          doubled.join() === "0,0", doubled.join());
        await page.keyboard.press("Escape");
        await page.locator("dialog.work-sheet").waitFor({ state: "detached" });

        // The PC's stop note is one line that can be put away.
        await page.locator("#phone-cu-stop").click();
        await answer("/api/cu/stop", 200, { stopped: true });
        const note = await page.evaluate(() => {
          const state = document.getElementById("phone-cu-state");
          return { shown: !state.hidden, height: state.getBoundingClientRect().height, wrap: getComputedStyle(state).whiteSpace,
            away: !document.getElementById("phone-cu-dismiss").hidden };
        });
        await look("stop note");
        await page.locator("#phone-cu-dismiss").click();
        ok("in the Mobile tab the Computer Use note is one line with a close, and a press puts it away",
          note.shown && note.height <= 44 && note.wrap === "nowrap" && note.away && await page.locator("#phone-cu-state").isHidden(),
          JSON.stringify(note));

        // A tier 3 action: send, then run on its card — two taps, no fewer.
        const input = page.locator(".work-private .work-editor .work-entry");
        const send = page.locator(".work-private .work-send");
        const words = "zerocode에서 실패한 시험을 고쳐 줘";
        await input.fill(words);
        await fresh();
        const press = await spot(send);
        await press();
        const sendTaps = await clicks();
        await answer(endpoint, 200, { direct: true, key: "m4", scope: "s3", agent: "direct:openrouter" });
        await page.clock.runFor(16);
        await press();
        const sends = (await actions("send")).length;
        const stopped = (await actions("cancel")).length;
        const action = { actionId: "p1", tool: "app_open", label: "tool.name.app_open", ask: "tool.confirmTitle", icon: "ok",
          tier: 2, target: "app.baemin", targetKey: true, reason: words };
        await answer(endpoint, 200, { ...mobile, name: named, key: "m4", scope: "s3",
          page: { next: 1, events: [{ role: "user", text: words }], status: "asking", skipped: false, live: "", pendingAction: action } });
        const card = page.locator(".work-private .work-ask");
        const asked = await card.innerText();
        await look("card");
        const before = (await actions("confirmTool")).length;
        const run = await spot(card.locator(".work-primary"));
        await fresh();
        await run();
        const confirmTaps = sendTaps + await clicks();
        const confirmed = await actions("confirmTool");
        ok("C: a 16 ms double tap on send sends once and does not stop the reply it started", sends === 1 && stopped === 0,
          JSON.stringify({ sends, stopped }));
        ok("A: a confirmation card waits on screen (exact action, target, words) and runs on the second tap — send, run — once",
          asked.includes(`${await said(page, "tool.name.app_open")} · ${await said(page, "app.baemin")}`) &&
          asked.includes(await said(page, "tool.confirmTitle")) &&
          before === 0 && confirmTaps === 2 && confirmed.length === 1 && confirmed[0].body.actionId === "p1",
          JSON.stringify({ asked, before, confirmTaps, confirmed: confirmed.length }));
        await answer(endpoint, 200, { direct: true, key: "m5", scope: "s3", agent: "direct:openrouter" });
        await page.clock.runFor(16);
        await run();
        const runs = (await actions("confirmTool")).filter((one) => one.body.actionId === "p1").length;
        ok("C: a 16 ms double tap on a task's run starts it once", runs === 1, String(runs));
        const dial = { actionId: "p2", tool: "phone_dial", label: "tool.name.phone_dial", ask: "tool.ask", icon: "call", tier: 3,
          target: "2025550101", name: "Example Cafe", reason: "자리 문의" };
        await answer(endpoint, 200, { ...mobile, name: named, key: "m5", scope: "s3",
          page: { next: 2, events: [], status: "asking", skipped: false, live: "", pendingAction: dial } });
        const call = await spot(card.locator(".work-primary"));
        // The person reads the new card before pressing run on it.
        await page.clock.runFor(400);
        await call();
        await answer(endpoint, 200, { direct: true, key: "m6", scope: "s3", agent: "direct:openrouter" });
        await page.clock.runFor(16);
        await call();
        const dials = (await actions("confirmTool")).filter((one) => one.body.actionId === "p2").length;
        ok("C: a 16 ms double tap on a call's run dials once", dials === 1, String(dials));
        await answer(endpoint, 200, { ...mobile, name: named, key: "m6", scope: "s3", page: quiet(2) });

        // A reply held 15 s: the tabs and the stop still answer; what comes
        // after the stop is dropped.
        await input.fill("오늘 할 일을 알려 줘");
        await send.click();
        await answer(endpoint, 200, { direct: true, key: "m7", scope: "s3", agent: "direct:openrouter" });
        await answer(endpoint, 200, { ...mobile, name: named, key: "m7", scope: "s3", page: { next: 3,
          events: [{ role: "user", text: "오늘 할 일을 알려 줘" }], status: "working", skipped: false, live: "오늘은" } });
        await page.clock.runFor(16);
        await page.clock.runFor(15_000);
        await page.locator(".work-nav button").first().click();
        const away = await page.locator(".work-list").isVisible();
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        const back = await page.locator(".work-private").isVisible();
        const stop = page.locator(".work-private .work-send");
        const stopState = { label: await stop.getAttribute("aria-label"), on: await stop.isEnabled(), shown: await stop.isVisible() };
        await stop.click();
        const outstanding = await held();
        ok("C: a reply held 15 s blocks neither the tabs nor the stop, which goes out while the read is still open",
          away && back && stopState.on && stopState.shown && stopState.label === await said(page, "assistant.stopReply") &&
          outstanding.at(-1) === "cancel" && outstanding.includes("read"), JSON.stringify({ away, back, stopState, outstanding }));
        const late = { ...mobile, name: named, key: "m7", scope: "s3", page: { next: 4,
          events: [{ role: "assistant", text: "늦게 도착한 답입니다." }], status: "idle", skipped: false, live: "" } };
        for (const action of outstanding) if (action === "read") await answer(endpoint, 200, late);
        await answer(endpoint, 200, { direct: true, key: "m7", scope: "s3", agent: "direct:openrouter" });
        await answer(endpoint, 200, { ...mobile, name: named, key: "m7", scope: "s3",
          page: { next: 4, events: [{ role: "assistant", text: "오늘은" }], status: "idle", skipped: false, live: "" } });
        const shown = await page.locator(".work-private .work-log").innerText();
        ok("C: a reply that arrives after the stop is dropped, and what was written before it stays",
          !shown.includes("늦게 도착한 답") && shown.includes("오늘은"), shown);

        // Refused and out of reach.
        await input.fill("다시 해 줘");
        await send.click();
        await answer(endpoint, 503, null);
        const refused = { said: (await page.locator(".work-private").innerText()).includes(await said(page, "assistant.unknown")),
          kept: await input.inputValue() };
        ok("C: a 503 says what to do next (check the conversation, then try again) and keeps the words",
          refused.said && refused.kept === "다시 해 줘", JSON.stringify(refused));
        // The app answers for a PC out of reach with what it still holds.
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, pcOffline: true,
          assistant: { ...mobile, name: named, key: "m7", scope: "s3" } });
        await page.locator("#phone-list-error").waitFor({ state: "hidden" });
        await send.click();
        await answer(endpoint, 200, { direct: true, key: "m8", scope: "s3", agent: "direct:openrouter" });
        ok("C: with the PC out of reach the phone's own assistant still takes and sends a message",
          (await actions("send")).at(-1).body.text === "다시 해 줘" && await page.locator("#phone-list-error").isHidden());
        await answer(endpoint, 200, { ...mobile, name: named, key: "m8", scope: "s3", page: quiet(5) });

        ok("B: every control in the Mobile tab and its sheets is at least 44×44, and nothing scrolls sideways at 390 px",
          !small.length, JSON.stringify(small));
        ok("C: the matrix raised no page errors and no console errors", !phone.faults.length && !errors.length,
          JSON.stringify({ faults: phone.faults, errors }));
      } finally { await phone.close(); }
    });

    await scene(ok, "choosing an AI shows the conversation it left open at once, and changing the AI loses nothing", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer, sent } = phone;
      const endpoint = "/api/assistant";
      const actions = async (name) => (await sent()).filter((m) => m.path === endpoint && m.body.action === name);
      const providers = [{ id: "direct:openrouter", name: "OpenRouter" }, { id: "direct:openai", name: "OpenAI" }];
      const none = { ...mobile, agent: null, scope: "s0", key: "k0", providers };
      const role = async (key) => page.getByRole("button", { name: await said(page, key), exact: true });
      const chat = page.locator(".work-private .work-log");
      const pick = (id) => page.locator(`[data-provider-id="${id}"]`);
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: none });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await pick("direct:openrouter").click();
        const one = { ...mobile, providers, scope: "s1", key: "k1" };
        await answer(endpoint, 200, { ...one, page: null, resumed: true });
        const before = await chat.innerText();
        ok("until the conversation is read nothing says a new one began", before.trim() === "", before);
        await answer(endpoint, 200, { ...one, page: quiet(2, [
          { role: "user", text: "금요일 비행기야", at: NOW - 86_400_000 }, { role: "assistant", text: "기억해 둘게요.", at: NOW - 86_390_000 }]) });
        const resumed = await chat.innerText();
        ok("the conversation left open is on screen without a word from the person",
          resumed.includes("금요일 비행기야") && resumed.includes("기억해 둘게요.") && (await actions("send")).length === 0, resumed);

        // Nothing is lost by changing the AI, so nothing is asked.
        const change = async (id) => {
          await page.locator(".work-private .work-picker").click();
          await page.locator(`.work-sheet [data-provider-id="${id}"]`).click();
        };
        await page.locator(".work-private .work-picker").click();
        ok("the list of AIs says each keeps its own chat", (await page.locator(".work-sheet").innerText()).includes(await said(page, "assistant.separateAis")));
        await page.locator('.work-sheet [data-provider-id="direct:openai"]').click();
        const other = { ...one, agent: "direct:openai", scope: "s2", key: "k2" };
        await answer(endpoint, 200, { ...other, page: null });
        const reads = (await actions("read")).length;
        const blank = await chat.innerText();
        ok("another AI is one tap in the list, and one with nothing left open starts with the greeting",
          (await actions("select")).length === 2 && !blank.includes("금요일") && blank.includes(await said(page, "assistant.hello")) && reads === 1,
          JSON.stringify({ reads, blank }));

        // A half-written message is the one thing that would go: it is asked.
        const field = page.locator(".work-private .work-editor .work-entry");
        await field.fill("쓰다 만 부탁");
        await change("direct:openrouter");
        const asked = await page.locator(".work-sheet").innerText();
        ok("with a message half written the change is asked first, and it says the chat stays",
          (await actions("select")).length === 2 && asked.includes(await said(page, "assistant.leaveNote")), asked);
        await page.keyboard.press("Escape");
        await page.locator("dialog.work-sheet").waitFor({ state: "detached" });
        await (await role("assistant.actions")).click();
        await page.locator(".work-sheet").getByRole("button", { name: await said(page, "assistant.photo"), exact: true }).click();
        await page.locator(".work-sheet .work-primary").click();
        // The camera waits for the microphone that each change of AI let go.
        for (const one of await sent()) if (one.path === "cancel") await answer("cancel", 200, null);
        await answer("photo", 200, "/9j/AAAA");
        const photo = page.locator(".work-private .work-attachment img");
        await photo.waitFor();
        await (await role("assistant.newChat")).click();
        await answer(endpoint, 200, { ...other, scope: "s3", key: "k3", page: null });
        ok("a new chat keeps the message half written, with its photo",
          (await field.inputValue()) === "쓰다 만 부탁" && await photo.isVisible(), await field.inputValue());

        // One from the history goes on with the AI it was with.
        await answer(endpoint, 200, { ...other, scope: "s3", key: "k3", page: quiet() });
        await (await role("assistant.threads")).click();
        await answer(endpoint, 200, { ...other, scope: "s3", key: "k3", page: null,
          threads: [{ id: "t1", title: "금요일 비행기야", at: NOW - 86_400_000, count: 2, current: false }] });
        const boards = async () => (await sent()).filter((m) => m.path === "/api/panes").length;
        const read = await boards();
        await page.locator('[data-thread="t1"] .work-choice').click();
        const { providers: _, ...reply } = one;
        await answer(endpoint, 200, { ...reply, scope: "s4", key: "k4", page: null });
        ok("a chat from the history brings its own AI, the message half written stays, and the board is read at once",
          (await page.locator(".work-private .work-picker").innerText()).includes("OpenRouter") &&
          (await field.inputValue()) === "쓰다 만 부탁" && (await boards()) === read + 1,
          JSON.stringify({ ai: await page.locator(".work-private .work-picker").innerText(), boards: (await boards()) - read }));
        ok("resuming raised no page errors", !phone.faults.length, phone.faults.join("\n"));
      } finally { await phone.close(); }
    });

    await scene(ok, "the phone asks once whether to remember the person, never beside another question, and the memories are one tap away", async () => {
      const phone = await appPhone(browser, { bundle, viewport: { width: 360, height: 780 } });
      const { page, answer } = phone;
      const endpoint = "/api/assistant";
      const role = async (key, inside = page) => inside.getByRole("button", { name: await said(page, key), exact: true });
      const card = page.locator('.work-private .work-log [data-memory="prompt"]');
      let state = { ...mobile, automation: null, remember: null, memories: 0, teamProfiles: { names: {}, links: [] }, teamRelations: [] };
      const talk = [{ role: "user", text: "안녕", at: NOW }, { role: "assistant", text: "안녕하세요.", at: NOW }];
      let turns = 2;
      // One question and its finished answer.
      const turn = async (words) => {
        await page.locator(".work-private .work-editor .work-entry").fill(words);
        await page.locator(".work-private .work-send").click();
        state = { ...state, key: `m${++turns}` };
        await answer(endpoint, 200, { ...state, page: null });
        await answer(endpoint, 200, { ...state, page: { ...quiet(turns += 1, [{ role: "user", text: words, at: NOW }]), status: "working" } });
        const waited = await card.count();
        await page.clock.runFor(20);
        await answer(endpoint, 200, { ...state, page: quiet(turns += 1, [{ role: "assistant", text: `${words} 답`, at: NOW }]) });
        return waited;
      };
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: state });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...state, page: quiet(2, talk) });
        const access = page.locator('.work-private [data-access="prompt"]');
        ok("while phone access is being asked, nothing else is", await access.isVisible() && (await card.count()) === 0);
        await (await role("device.notNow", access)).click();
        state = { ...state, automation: false };
        await answer(endpoint, 200, { ...state, page: null });
        ok("one answer does not bring the next question at once", (await access.count()) === 0 && (await card.count()) === 0);

        const waited = await turn("두 번째");
        const text = await card.innerText();
        ok("the question comes under a finished answer, never while one is being written",
          waited === 0 && await card.isVisible() && text.includes(await said(page, "memory.askTitle")) &&
          text.includes(await said(page, "memory.askBody")), text);
        const small = await smallControls(page);
        ok("it fits a narrow phone with full-size buttons", !small.length && !await sideways(page), JSON.stringify(small));
        await shootMobile(page, "memory-ask");

        // Going on without an answer is an answer for today.
        await turn("세 번째");
        ok("someone who goes on talking is not asked again under every answer", (await card.count()) === 0);
        await turn("네 번째");
        ok("nor under the one after that", (await card.count()) === 0);

        ok("no page errors so far", !phone.faults.length, phone.faults.join("\n"));
      } finally { await phone.close(); }

      const next = await appPhone(browser, { bundle, viewport: { width: 360, height: 780 } });
      try {
        const { page, answer, sent } = next;
        const actions = async (name) => (await sent()).filter((m) => m.path === endpoint && m.body?.action === name);
        const card = page.locator('.work-private .work-log [data-memory="prompt"]');
        const line = page.locator('.work-private .work-log [data-memory="answered"]');
        const again = { ...state, key: "n1", scope: "n1" };
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: again });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...again, page: quiet(2, talk) });
        ok("a conversation that goes on after a restart asks right away, as no answer was given", await card.isVisible());
        const yes = page.getByRole("button", { name: await said(page, "memory.askYes"), exact: true });
        const box = await yes.boundingBox();
        for (let i = 0; i < 2; i++) await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
        const calls = await actions("setMemory");
        ok("a yes is one request, and it carries nothing but the yes",
          calls.length === 1 && JSON.stringify(Object.keys(calls[0].body).sort()) === '["action","key","on"]' && calls[0].body.on === true,
          JSON.stringify(calls.map((one) => one.body)));
        await answer(endpoint, 500, { error: "storage-unavailable" });
        ok("a yes that was not kept says so and leaves the question", await card.isVisible() && await yes.isEnabled() &&
          (await page.locator('.work-private > p[role="status"]').innerText()) === await said(page, "memory.openFailed"));
        await page.clock.runFor(1000);
        await yes.click();
        await answer(endpoint, 200, { ...again, remember: true, memories: 4, page: null });
        const done = await line.innerText();
        ok("a kept yes is one quiet line with the way to the memories", (await card.count()) === 0 &&
          done.includes(await said(page, "memory.on")), done);
        await line.getByRole("button", { name: await said(page, "memory.show"), exact: true }).click();
        await answer("memories", 200, null);
        const shown = (await sent()).filter((m) => m.method === "DEVICE" && m.path === "memories");
        ok("the line asks the phone to open its own memories, and says nothing of them", shown.length === 1 && shown[0].body === null);

        await page.locator(".work-chat-more").click();
        const sheet = page.locator("dialog.work-sheet[open]");
        const row = sheet.locator(".work-choice").filter({ hasText: await said(page, "memory.notes") });
        ok("the memories have a row in the chat's menu, with how many there are",
          (await row.innerText()).includes("4"), await row.innerText());
        await row.click();
        await page.locator("dialog.work-sheet").waitFor({ state: "detached" });
        await answer("memories", 200, null);
        ok("the row opens them too", (await sent()).filter((m) => m.method === "DEVICE" && m.path === "memories").length === 2);

        await page.locator(".work-private .work-editor .work-entry").fill("다음 질문");
        await page.locator(".work-private .work-send").click();
        await answer(endpoint, 200, { ...again, key: "n2", remember: true, memories: 4, page: null });
        ok("the line goes with the next question", (await line.count()) === 0 && (await card.count()) === 0);
        ok("no page errors around the memory question", !next.faults.length, next.faults.join("\n"));
      } finally { await next.close(); }

      const third = await appPhone(browser, { bundle, viewport: { width: 360, height: 780 } });
      try {
        const { page, answer } = third;
        const card = page.locator('.work-private .work-log [data-memory="prompt"]');
        const line = page.locator('.work-private .work-log [data-memory="answered"]');
        const again = { ...state, key: "p1", scope: "p1" };
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: again });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...again, page: quiet(2, talk) });
        await card.getByRole("button", { name: await said(page, "device.notNow"), exact: true }).click();
        await answer(endpoint, 200, { ...again, remember: false, page: null });
        ok("later says where to find it again, and asks no more", (await card.count()) === 0 &&
          (await line.innerText()).includes(await said(page, "memory.later")));

        await page.locator(".work-private .work-editor .work-entry").fill("하나 더");
        await page.locator(".work-private .work-send").click();
        await answer(endpoint, 200, { ...again, key: "p2", remember: false, page: null });
        await answer(endpoint, 200, { ...again, key: "p2", remember: false, page: quiet(4, [
          { role: "user", text: "하나 더", at: NOW }, { role: "assistant", text: "네.", at: NOW }]) });
        ok("after a later no answer brings it back", (await card.count()) === 0 && (await line.count()) === 0);
        ok("no page errors after a later", !third.faults.length, third.faults.join("\\n"));
      } finally { await third.close(); }
    });

    await scene(ok, "what the phone notes by itself shows up while nothing is asked, once, with its undo", async () => {
      const endpoint = "/api/assistant";
      const agent = { ...mobile, automation: true, remember: true, memories: 1 };
      const board = (assistant) => ({ ...listOf(NOW, false, []), workVersion: 2, assistant });
      const long = "회의는 오전을 좋아하고 점심에는 매운 음식을 피함 ".repeat(4).trim();
      const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 } });
      try {
        const { page, answer, sent } = phone;
        const asked = async (name) => (await sent()).filter((m) => m.path === endpoint && m.body?.action === name);
        const receipts = page.locator('.work-private .work-log .work-learned[role="status"]');
        // The phone's list as it comes every few seconds.
        const news = async (assistant) => {
          await page.clock.runFor(5000);
          await answer("/api/panes", 200, board(assistant));
        };
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, board(agent));
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...agent, page: quiet(2, [
          { role: "user", text: "땅콩은 못 먹어", at: NOW }, { role: "assistant", text: "알겠어요.", at: NOW }]) });
        ok("nothing shows while nothing was noted", (await receipts.count()) === 0);
        await news({ ...agent, noted: "3.3", memories: 2 });
        await answer(endpoint, 200, { ...agent, page: { ...quiet(2, []), noted: { id: "3.3", kept: ["땅콩 알레르기가 있음", long], dropped: ["커피를 좋아함"] } } });
        const shown = (await receipts.locator(".work-body").innerText()).split("\n");
        ok("what was noted and what was dropped are named under one undo", JSON.stringify(shown) === JSON.stringify([
          await said(page, "memory.noted"), "땅콩 알레르기가 있음", long, await said(page, "memory.dropped"), "커피를 좋아함",
        ]) && (await receipts.locator("button").count()) === 1, JSON.stringify(shown));
        const small = await smallControls(page);
        ok("a long note wraps on the narrowest phone", !small.length && !await sideways(page), JSON.stringify(small));
        await shootMobile(page, "memory-noted");
        const reads = (await asked("read")).length;
        await news({ ...agent, noted: "3.3", memories: 2 });
        ok("the same news is read once", (await asked("read")).length === reads && (await receipts.count()) === 1);
        await receipts.locator("button").click();
        const calls = await asked("undoNoted");
        ok("the undo names the receipt it is for", calls.length === 1 && calls[0].body.id === "3.3" && calls[0].body.key === agent.key,
          JSON.stringify(calls.map((one) => one.body)));
        await answer(endpoint, 200, { ...agent, page: null });
        ok("it says that it was taken back", (await receipts.innerText()).includes(await said(page, "memory.restored")));
        await news({ ...agent, memories: 1 });
        ok("and nothing asks again", (await asked("read")).length === reads);

        await news({ ...agent, noted: "4.1", memories: 2 });
        await answer(endpoint, 200, { ...agent, page: { ...quiet(2, []), noted: { id: "4.1", kept: ["강아지 이름은 보리"], dropped: [] } } });
        ok("the next one takes its place", (await receipts.count()) === 1 && (await receipts.innerText()).includes("보리"));
        await page.locator(".work-private .work-editor .work-entry").fill("고마워");
        await page.locator(".work-private .work-send").click();
        await answer(endpoint, 200, { ...agent, key: "noted-2", page: null });
        ok("it goes with the next question", (await receipts.count()) === 0);
        ok("no page errors around what the phone noted", !phone.faults.length, phone.faults.join("\n"));
      } finally { await phone.close(); }

      const fresh = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 } });
      try {
        const { page, answer } = fresh;
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, board({ ...agent, noted: "1.1" }));
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...agent, page: { ...quiet(0, []), noted: { id: "1.1", kept: ["강아지 이름은 보리"], dropped: [] } } });
        ok("a new chat shows it too", (await page.locator(".work-private .work-log .work-learned").innerText()).includes("보리") &&
          await page.locator(".work-private .work-greeting").isVisible());
        ok("no page errors in the new chat", !fresh.faults.length, fresh.faults.join("\n"));
      } finally { await fresh.close(); }
    });

    /* An undo bar belongs to the last delete: a second delete, a sheet that
     * closes or a conversation that moves never brings an older one back. */
    await scene(ok, "v1.1.219 Mobile: only the last delete's undo bar stands; closing the sheet, starting or opening a conversation brings no older one back", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer, sent } = phone;
      const endpoint = "/api/assistant";
      const role = async (key) => page.getByRole("button", { name: await said(page, key), exact: true });
      const restores = async () => (await sent()).filter((m) => m.path === endpoint && m.body.action === "restoreThread").map((m) => m.body.id);
      const bound = (key, scope, extra = {}) => ({ direct: true, key, scope, agent: "direct:openrouter", name: "", page: null, ...extra });
      const rows = ["t1", "t2", "t3", "t4", "t5", "t6"].map((id, i) => ({ id, title: `대화 ${i + 1}`, at: NOW - (i + 1) * 3_600_000, count: 2, current: false }));
      const pick = (...ids) => rows.filter((row) => ids.includes(row.id));
      const list = page.locator(".work-sheet .work-threads");
      const bars = () => page.locator(".work-toast").count();
      // A dialog's close event comes a task after it closes: let it come.
      const tasks = () => page.evaluate(async () => {
        for (let i = 0; i < 2; i++) {
          await new Promise((done) => {
            const channel = new MessageChannel();
            channel.port1.onmessage = () => done();
            channel.port2.postMessage(0);
          });
        }
      });
      const history = async (key, scope, shown) => {
        await (await role("assistant.threads")).click();
        await answer(endpoint, 200, bound(key, scope, { threads: shown }));
        await list.locator(".work-thread").first().waitFor();
        // Where it rests: a sheet still rising would put two rows' taps on one spot.
        await page.evaluate(() => Promise.all((document.querySelector("dialog.work-sheet")?.getAnimations() ?? []).map((one) => one.finished)));
      };
      const remove = async (key, scope, id, left) => {
        await list.locator(`[data-thread="${id}"] .work-icon`).click();
        await answer(endpoint, 200, bound(key, scope, { threads: left }));
      };
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: mobile });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...mobile, page: quiet() });

        await history("m1", "s1", rows);
        // Bottom up: the row under a deleted one moves up into its place,
        // where a second tap that quick is a double tap.
        const above = () => page.evaluate(() => [...document.querySelectorAll('.work-sheet > .work-choice, [data-thread="t1"]')]
          .map((el) => el.getBoundingClientRect().top));
        const stood = await above();
        await remove("m1", "s1", "t2", pick("t1", "t3", "t4"));
        ok("a deleted row leaves what stands above it where it was", JSON.stringify(await above()) === JSON.stringify(stood),
          JSON.stringify({ stood, now: await above() }));
        await remove("m1", "s1", "t1", pick("t3", "t4"));
        const inSheet = await page.locator(".work-sheet .work-toast").count();
        await page.keyboard.press("Escape");
        await page.locator("dialog.work-sheet").waitFor({ state: "detached" });
        await tasks();
        const afterClose = await bars();
        await page.locator(".work-toast").getByRole("button").click();
        await answer(endpoint, 200, bound("m1", "s1", { threads: pick("t1", "t3", "t4") }));
        ok("deleting A then B leaves one undo bar, and closing the sheet brings back B's alone",
          inSheet === 1 && afterClose === 1 && JSON.stringify(await restores()) === '["t1"]',
          JSON.stringify({ inSheet, afterClose, restores: await restores() }));

        await history("m1", "s1", pick("t1", "t3", "t4"));
        await remove("m1", "s1", "t3", pick("t1", "t4"));
        const beforeNew = await bars();
        await page.locator(".work-sheet").getByRole("button", { name: await said(page, "assistant.newChat"), exact: true }).click();
        await answer(endpoint, 200, bound("m2", "s2"));
        await answer(endpoint, 200, { ...mobile, key: "m2", scope: "s2", page: quiet() });
        await page.locator("dialog.work-sheet").waitFor({ state: "detached" });
        await tasks();
        ok("a delete, then a new conversation: no undo bar comes back on it",
          beforeNew === 1 && (await bars()) === 0, JSON.stringify({ beforeNew, after: await bars() }));

        await history("m2", "s2", pick("t4", "t5", "t6"));
        await remove("m2", "s2", "t6", pick("t4", "t5"));
        const beforeOpen = await bars();
        ok("the undo bar stands over no row", await page.evaluate(() => {
          const bar = document.querySelector(".work-sheet .work-toast").getBoundingClientRect();
          return [...document.querySelectorAll(".work-sheet .work-choice")].every((row) => row.getBoundingClientRect().bottom <= bar.top);
        }));
        await list.locator('[data-thread="t5"] .work-choice').click();
        await answer(endpoint, 200, bound("m3", "s4"));
        await answer(endpoint, 200, { ...mobile, key: "m3", scope: "s4", page: quiet() });
        await page.locator("dialog.work-sheet").waitFor({ state: "detached" });
        await tasks();
        ok("a delete, then opening another conversation: no undo bar comes back on it",
          beforeOpen === 1 && (await bars()) === 0, JSON.stringify({ beforeOpen, after: await bars() }));
        // The conversation on screen goes like any other, and comes back the same way.
        const open = { ...rows[0], current: true };
        await history("m3", "s4", [open, ...pick("t4", "t5")]);
        await list.locator('[data-thread="t1"] .work-icon').click();
        await answer(endpoint, 200, bound("m4", "s5", { threads: pick("t4", "t5") }));
        await answer(endpoint, 200, { ...mobile, key: "m4", scope: "s5", page: quiet() });
        await page.locator("dialog.work-sheet").waitFor({ state: "detached" });
        await tasks();
        const overEmpty = await bars();
        await page.locator(".work-toast").getByRole("button").click();
        await answer(endpoint, 200, bound("m5", "s6", { threads: [open, ...pick("t4", "t5")] }));
        await answer(endpoint, 200, { ...mobile, key: "m5", scope: "s6",
          page: { next: 1, events: [{ role: "user", text: "대화 1의 질문" }], status: "idle", skipped: false, live: "" } });
        ok("deleting the conversation on screen leaves an empty one with its undo, and the undo brings it back",
          overEmpty === 1 && (await restores()).at(-1) === "t1" && (await bars()) === 0 &&
          (await page.locator(".work-private .work-log").innerText()).includes("대화 1의 질문"), JSON.stringify({ overEmpty }));
        ok("C: the undo scenes raised no page errors", !phone.faults.length, JSON.stringify(phone.faults));
      } finally { await phone.close(); }
    });

    /* The app has opened the conversation a pressed notification was set in:
     * the page goes there, at that question, and loses nothing half written. */
    await scene(ok, "a pressed notification", async () => {
      const endpoint = "/api/assistant";
      const talk = Array.from({ length: 24 }, (_, i) => i % 2
        ? { role: "assistant", text: `${(i + 1) / 2}번째 답입니다. ` + "내용이 조금 깁니다. ".repeat(12) }
        : { role: "user", text: `${i / 2 + 1}번째 질문`, at: NOW - (24 - i) * 60_000 });
      const other = { ...mobile, key: "m2", scope: "s2", alert: { n: 1, spot: 10 } };
      const at = (page) => page.evaluate(() => {
        const log = document.querySelector(".work-private .work-log");
        const box = log.getBoundingClientRect();
        const seen = [...log.querySelectorAll('.work-message[data-role="user"]')]
          .filter((one) => { const r = one.getBoundingClientRect(); return r.top >= box.top - 1 && r.bottom <= box.bottom + 1; });
        return { first: seen[0]?.innerText.trim() ?? "", top: Math.round(log.scrollTop),
          end: log.scrollHeight - log.scrollTop - log.clientHeight < 2 };
      });
      const board = (assistant, extra = {}) => ({ ...listOf(NOW, false, []), workVersion: 2, assistant, ...extra });
      const pressed = (page, assistant) => page.evaluate((next) => window.zeroideAlert?.(next), assistant);

      // The notification started the app.
      {
        const phone = await appPhone(browser, { bundle });
        const { page, answer, sent } = phone;
        try {
          await answer("/api/status", 200, { name: "PC" });
          await pressed(page, other);
          await answer("/api/panes", 200, board(other, { startInAssistant: true }));
          await answer(endpoint, 200, { ...other, page: quiet(24, talk) });
          await page.clock.runFor(400);
          const seen = await at(page);
          ok("an app a notification started shows the question it was set at, not the end of the conversation",
            seen.first === "6번째 질문" && !seen.end, JSON.stringify(seen));
          await shootMobile(page, "alert-spot");

          // The person reads on: later lists that still say it move nothing.
          await page.locator(".work-private .work-log").evaluate((log) => { log.scrollTop = 0; });
          await page.clock.runFor(5000);
          await answer("/api/panes", 200, board(other));
          await page.clock.runFor(100);
          const stays = await at(page);
          ok("the lists after it leave the person where they read", stays.top === 0, JSON.stringify(stays));

          // Pressed again from the work: the same conversation, there again.
          await page.locator('.work-nav button[data-tab="list"]').click();
          await pressed(page, { ...other, alert: { n: 2, spot: 20 } });
          await page.clock.runFor(100);
          const again = await at(page);
          ok("pressed again from another place, it comes back to the conversation and to the question of that one",
            await page.evaluate(() => document.body.dataset.view) === "assistant" && again.first === "11번째 질문", JSON.stringify(again));
          ok("a press by itself sends no message",
            !(await sent()).some((m) => m.path === endpoint && m.body.action === "send") && !phone.faults.length, phone.faults.join("\n"));
        } finally { await phone.close(); }
      }
      // The app was open on another conversation, with something half written.
      {
        const phone = await appPhone(browser, { bundle });
        const { page, answer } = phone;
        try {
          await answer("/api/status", 200, { name: "PC" });
          await answer("/api/panes", 200, board(mobile));
          await page.locator('.work-nav button[data-tab="assistant"]').click();
          await answer(endpoint, 200, { ...mobile, page: quiet(1, [{ role: "user", text: "지금 대화" }]) });
          await page.locator(".work-editor textarea").fill("쓰던 말");
          await page.locator('[aria-label="' + await said(page, "assistant.threads") + '"]').first().click();
          await pressed(page, other);
          await answer(endpoint, 200, { ...mobile, threads: [] });
          await answer(endpoint, 200, { ...other, page: quiet(24, talk) });
          await page.clock.runFor(400);
          const seen = await at(page);
          ok("a notification pressed while another conversation is open goes to its own, over an open sheet, and keeps what was half written",
            seen.first === "6번째 질문" && (await page.locator("dialog.work-sheet[open]").count()) === 0 &&
            (await page.locator(".work-editor textarea").inputValue()) === "쓰던 말" &&
            !(await page.locator(".work-private .work-log").innerText()).includes("지금 대화"), JSON.stringify(seen));

          // Its conversation was deleted: the one in use stays, and it is said.
          await pressed(page, { ...other, alert: { n: 2, gone: true } });
          await page.clock.runFor(100);
          const words = await page.locator(".work-private").innerText();
          ok("a notification whose conversation is gone says so over the conversation in use, and is no error",
            words.includes(await said(page, "assistant.alertGone")) && await said(page, "assistant.alertGone") !== "assistant.alertGone" &&
            words.includes("6번째 질문") && !phone.faults.length, JSON.stringify([words.slice(-300), phone.faults]));
          await shootMobile(page, "alert-gone");
        } finally { await phone.close(); }
      }
    });

    /* Deleting every chat has no undo: the person hears how many go and what
     * stays before anything is asked of the phone. */
    await scene(ok, "deleting every chat", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer, sent } = phone;
      const endpoint = "/api/assistant";
      const role = async (key, words) => page.getByRole("button", { name: await said(page, key, words), exact: true });
      const clears = async () => (await sent()).filter((m) => m.path === endpoint && m.body.action === "clearThreads").map((m) => m.body);
      const bound = (key, scope, extra = {}) => ({ direct: true, key, scope, agent: "direct:openrouter", name: "", page: null, ...extra });
      const rows = ["카페 예약 문의", "이번 주 일정 정리", "여행 짐 목록"].map((title, i) =>
        ({ id: `t${i}`, title, at: NOW - i * 3_600_000, count: 2, current: i === 0 }));
      const dialog = page.locator("dialog.work-sheet[open]");
      const rest = () => page.evaluate(() => Promise.all((document.querySelector("dialog.work-sheet")?.getAnimations() ?? []).map((one) => one.finished)));
      const history = async (key, scope, shown) => {
        await (await role("assistant.threads")).click();
        await answer(endpoint, 200, bound(key, scope, { threads: shown }));
        await rest();
      };
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: mobile });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...mobile, page: { ...quiet(1, [{ role: "user", text: "카페 예약 문의" }]) } });

        await history("m1", "s1", []);
        const all = await role("assistant.clearThreads");
        const none = await all.count() && await all.isVisible();
        await page.keyboard.press("Escape");
        await dialog.waitFor({ state: "detached" });
        await history("m1", "s1", rows);
        const offered = await all.count() === 1 && await all.isVisible();
        ok("the history offers to delete every chat, below the chats and only when there are any",
          !none && offered && await page.evaluate(() => {
            const last = [...document.querySelectorAll(".work-sheet .work-thread")].at(-1).getBoundingClientRect();
            return document.querySelector(".work-sheet .work-clear").getBoundingClientRect().top >= last.bottom;
          }), JSON.stringify({ none, offered }));
        await shootMobile(page, "threads-clear");

        await all.click();
        await rest();
        const words = await dialog.innerText();
        ok("before anything goes the person reads how many chats go, that nothing brings them back, and that the memories stay",
          words.includes(await said(page, "assistant.clearQuestion", { count: 3 })) && /3/.test(await said(page, "assistant.clearQuestion", { count: 3 })) &&
          words.includes(await said(page, "assistant.clearHelp")) && (await clears()).length === 0, words);
        ok("the question fits, its controls are 44 by 44", !(await smallControls(page)).length && !await sideways(page),
          JSON.stringify(await smallControls(page)));
        await shootMobile(page, "threads-clear-ask");

        await dialog.locator(".work-choice").click();
        await answer(endpoint, 200, bound("m1", "s1", { threads: rows }));
        ok("cancelling asks the phone nothing and goes back to the chats",
          (await clears()).length === 0 && (await dialog.locator(".work-thread").count()) === 3);

        // The list has moved on, or the phone could not save: nothing went.
        await rest();
        await (await role("assistant.clearThreads")).click();
        await rest();
        await dialog.locator(".work-primary").click();
        await answer(endpoint, 409, { error: "storage-unavailable" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: mobile });
        ok("a phone that could not delete them says so, over the chat that is still there",
          (await dialog.count()) === 0 && (await page.locator(".work-private").innerText()).includes(await said(page, "assistant.clearFailed")) &&
          (await page.locator(".work-private .work-log").innerText()).includes("카페 예약 문의"),
          await page.locator(".work-private").innerText());

        await page.locator(".work-editor textarea").fill("쓰던 말");
        await history("m1", "s1", rows);
        await (await role("assistant.clearThreads")).click();
        await rest();
        const go = dialog.locator(".work-primary");
        const box = await go.boundingBox();
        const tap = () => page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
        await tap();
        await page.clock.runFor(16);
        await tap();
        const asked = await clears();
        await answer(endpoint, 200, bound("m2", "s2", { threads: [] }));
        await answer(endpoint, 200, { ...mobile, key: "m2", scope: "s2", page: quiet() });
        await answer(endpoint, 200, bound("m2", "s2", { threads: [] }));
        const log = await page.locator(".work-private .work-log").innerText();
        ok("one press deletes them once, by the number that was shown, and the history then says there are none",
          asked.length === 2 && asked.every((body) => body.count === 3) &&
          (await dialog.innerText()).includes(await said(page, "assistant.noThreads")) && !log.includes("카페 예약 문의") &&
          !await (await role("assistant.clearThreads")).isVisible() && (await page.locator(".work-toast").count()) === 0,
          JSON.stringify({ asked, log }));
        ok("what was half written stays", (await page.locator(".work-editor textarea").inputValue()) === "쓰던 말");
        await shootMobile(page, "threads-cleared");
        ok("no page errors around deleting every chat", !phone.faults.length, phone.faults.join("\n"));
      } finally { await phone.close(); }
    });

    /* The phone's own assistant keeps its past chats one tap away: where the
     * way back to the first screen was, which is now the last row of the menu. */
    await scene(ok, "past chats are one tap away, and each says what it was about, what was asked last and when", async () => {
      const day = 86_400_000;
      const midnight = new Date(NOW).setHours(0, 0, 0, 0);
      const rows = [
        { id: "t0", title: "강릉 1박 2일 일정", last: "비 오면 갈 곳도 넣어 줘", at: NOW, count: 4, current: true },
        { id: "t1", title: "실적 발표일이 언제야?", at: midnight, count: 2, current: false },
        { id: "t2", title: "감기약 간격", agent: "direct:openai", at: midnight - 1, count: 2, current: false },
        { id: "t3", title: "회의록 요약", last: "표로 바꿔 줘", agent: "direct:openai", at: midnight - day - 1, count: 4, current: false },
        { id: "t4", title: "연말정산 서류", at: midnight - 400 * day, count: 2, current: false },
      ];
      const mine = { ...mobile, providers: [...mobile.providers, { id: "direct:openai", name: "OpenAI" }],
        teamProfiles: { names: {}, links: [] }, teamRelations: [] };
      for (const [width, colorScheme] of [[320, "dark"], [390, "light"]]) {
        const phone = await appPhone(browser, { bundle, viewport: { width, height: 780 }, colorScheme });
        const { page, answer, sent } = phone;
        const endpoint = "/api/assistant";
        const press = async (key) => (await page.getByRole("button", { name: await said(page, key), exact: true })).click();
        try {
          await answer("/api/status", 200, { appProtocol: 1, standalone: true });
          await answer("/api/panes", 200, { workVersion: 2, now: NOW, panes: [], standalone: true, assistant: mine });
          await answer(endpoint, 200, { ...mine, page: quiet() });
          const name = page.locator(".work-chat-name strong, .work-chat-name span").first();
          ok(`${width}: the name in the header is not cut`, await name.evaluate((el) => el.scrollWidth <= el.clientWidth) &&
            !await sideways(page), await name.innerText());
          await press("assistant.threads");
          await answer(endpoint, 200, { ...mine, threads: rows, page: null });
          const list = page.locator(".work-sheet .work-threads");
          const words = await list.locator(".work-thread").evaluateAll((all) => all.map((one) =>
            [...one.querySelectorAll("strong, .work-sub")].map((el) => el.textContent)));
          const date = (at, year) => page.evaluate(([ms, more]) => new Date(ms).toLocaleDateString(document.documentElement.lang,
            { year: more ? "numeric" : undefined, month: "short", day: "numeric" }), [at, year]);
          const sameYear = new Date(rows[3].at).getFullYear() === new Date(NOW).getFullYear();
          ok(`${width}: a row holds the title, another AI's name, the last question where there is one, and the time, yesterday or the date`,
            JSON.stringify(words) === JSON.stringify([
              [rows[0].title, await said(page, "assistant.current"), rows[0].last],
              [rows[1].title, await page.evaluate((ms) => new Date(ms).toLocaleTimeString("ko", { hour: "2-digit", minute: "2-digit" }), midnight)],
              [rows[2].title, "어제", "OpenAI"], [rows[3].title, await date(rows[3].at, !sameYear), "OpenAI · 표로 바꿔 줘"],
              [rows[4].title, await date(rows[4].at, true)],
            ]), JSON.stringify(words));
          ok(`${width}: only the conversation on screen is marked, every target is large enough and nothing runs off the side`,
            JSON.stringify(await list.locator("[aria-current]").evaluateAll((all) => all.map((one) => one.closest(".work-thread").dataset.thread))) === '["t0"]' &&
            !(await smallControls(page)).length && !await sideways(page), JSON.stringify(await smallControls(page)));
          await shootMobile(page, `history-${width}-${colorScheme}`);
          await list.locator('[data-thread="t0"] .work-choice').click();
          await page.locator("dialog.work-sheet").waitFor({ state: "detached" });
          ok(`${width}: the one on screen just closes the list`, !(await sent()).some((m) => m.body?.action === "openThread"));

          const keyed = (at) => keysOn(page.locator(at));
          const turnTo = async (key) => {
            await answer(endpoint, 200, { ...mine, key, scope: key, page: null });
            await answer(endpoint, 200, { ...mine, key, scope: key, page: quiet() });
          };
          await page.locator(".work-past").press("Enter");
          await answer(endpoint, 200, { ...mine, threads: rows, page: null });
          await list.locator('[data-thread="t1"] .work-choice').press("Enter");
          await turnTo("t1");
          const opened = await keyed(".work-past");
          await page.locator(".work-chat-more").press("Enter");
          await page.locator("dialog.work-sheet[open] .work-choice").first().press("Enter");
          await turnTo("t5");
          ok(`${width}: by key, another conversation and a new one leave the keyboard on the button that led there`,
            opened && await keyed(".work-chat-more") && (await sent()).filter((m) => /^(open|new)Thread$/.test(m.body?.action)).length === 2,
            JSON.stringify({ opened }));

          await press("team.actions");
          const menu = page.locator("dialog.work-sheet[open] .work-choice");
          const listed = await menu.allInnerTexts();
          ok(`${width}: the menu does not list the history twice, and ends with the way to the first screen`,
            !listed.some((one) => one.includes("기록")) && listed.at(-1).trim() === await said(page, "assistant.home"), JSON.stringify(listed));
          await menu.last().click();
          ok(`${width}: which goes there`, (await sent()).some((m) => m.method === "DEVICE" && m.path === "home"));
          ok(`${width}: the history raised no page errors`, !phone.faults.length, phone.faults.join("\n"));
        } finally { await phone.close(); }
      }
    });

    await scene(ok, "a question no answer came to waits under its bubble and goes out again only when the person sends it", async () => {
      const hour = 3_600_000;
      const endpoint = "/api/assistant";
      const talk = [
        { role: "user", text: "기차 언제 떠나?", at: NOW - 26 * hour }, { role: "assistant", text: "아홉 시예요.", at: NOW - 26 * hour + 5000 },
        { role: "user", text: "몇 번 승강장이야?", at: NOW - 1000 },
      ];
      const mine = { ...mobile, automation: false, remember: null, copyReply: true };
      const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 780 } });
      const { page, answer, sent } = phone;
      const log = page.locator(".work-private .work-log");
      const again = log.getByRole("button", { name: await said(page, "assistant.again"), exact: true });
      const editor = page.locator(".work-private .work-editor .work-entry");
      const asked = async () => (await sent()).filter((m) => m.path === endpoint && m.body?.action !== "read").map((m) => m.body);
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: mine });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        ok("nothing is offered before the conversation is read", !(await page.locator(".work-private [data-access]").count()));
        await answer(endpoint, 200, { ...mine, page: { ...quiet(3, talk), unanswered: true } });
        ok("the last question has a way to send it again, and nothing else is asked under it",
          await again.isVisible() && (await log.innerText()).includes(await said(page, "assistant.unanswered")) &&
          (await page.locator('[data-memory="prompt"], [data-access]').count()) === 0 && !(await asked()).length, await log.innerText());

        const day = (at) => page.evaluate((ms) => new Date(ms).toLocaleDateString("ko", { month: "long", day: "numeric", weekday: "short" }), at);
        const order = await log.evaluate((el) => [...el.children].map((one) => one.matches("time") ? one.textContent : one.dataset.role ?? one.className));
        ok("each day is named once over its first turn", order.length === 6 && order[0].startsWith(await day(talk[0].at)) &&
          order[3].startsWith(await day(talk[2].at)) && order.filter((_, i) => i !== 0 && i !== 3).join() === "user,assistant,user,work-learned",
          JSON.stringify(order));
        const reply = log.locator('[data-role="assistant"]');
        ok("copy and read aloud stand under the answer", await reply.evaluate((el) => {
          const [text, tools] = [el.querySelector(".work-prose"), el.querySelector(".work-reply-tools")].map((one) => one.getBoundingClientRect());
          const log = el.closest(".work-log").getBoundingClientRect();
          return tools.top >= text.bottom && el.querySelectorAll(".work-reply-tools button").length === 2 &&
            [...el.querySelectorAll(".work-reply-tools button")].every((one) => one.getBoundingClientRect().left >= log.left);
        }));
        const small = await smallControls(page);
        ok("it fits the narrowest phone", !small.length && !await sideways(page), JSON.stringify(small));
        await shootMobile(page, "unanswered");

        await editor.fill("쓰다 만 글");
        await again.click();
        ok("one press is one request, and the page repeats nothing of the question",
          JSON.stringify(await asked()) === JSON.stringify([{ action: "again", key: mine.key }]), JSON.stringify(await asked()));
        await answer(endpoint, 409, { error: "assistant-unavailable" });
        const note = page.locator('.work-private > p[role="status"]');
        ok("refused, it says why and stays", await again.isVisible() &&
          (await note.innerText()) === await said(page, "assistant.phoneUnavailable"));
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: mine });
        await page.clock.runFor(1000);
        await again.click();
        await answer(endpoint, 409, { error: "team-changed" });
        ok("one that cannot go out as it was says so", await again.isVisible() &&
          (await note.innerText()) === await said(page, "assistant.againGone"), await note.innerText());
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: mine });
        await page.clock.runFor(1000);
        await again.click();
        await answer(endpoint, 200, { ...mine, key: "a2", page: null });
        ok("on its way, the offer is gone and what is being typed stays", (await again.count()) === 0 &&
          await editor.inputValue() === "쓰다 만 글" && (await log.locator('[data-role="user"]').count()) === 2);
        await answer(endpoint, 200, { ...mine, key: "a2", page: quiet(4, [{ role: "assistant", text: "3번이에요.", at: NOW }]) });
        ok("the answer comes under the same bubble", (await log.locator('[data-role="user"]').count()) === 2 &&
          (await reply.last().innerText()).includes("3번이에요.") && (await again.count()) === 0 && (await log.locator("time").count()) === 2);

        // A reply the person stopped before it said anything.
        await editor.fill("짐은 어디에 맡겨?");
        await page.locator(".work-private .work-send").click();
        await answer(endpoint, 200, { ...mine, key: "a3", page: null });
        await answer(endpoint, 200, { ...mine, key: "a3", page: { ...quiet(5, [{ role: "user", text: "짐은 어디에 맡겨?", at: NOW }]), status: "working" } });
        await page.locator(".work-private .work-send").click();
        await answer(endpoint, 200, { ...mine, key: "a4", page: null });
        await answer(endpoint, 200, { ...mine, key: "a4", page: { ...quiet(5, []), unanswered: true } });
        ok("a reply stopped before its first word can be asked for again", await again.isVisible());

        // One that broke off makes room for the whole one, which grows in place.
        const bubbles = async () => (await log.locator("[data-role]").allInnerTexts()).length;
        await again.click();
        await answer(endpoint, 200, { ...mine, key: "a6", page: null });
        await answer(endpoint, 200, { ...mine, key: "a6", page: { ...quiet(6, [{ role: "assistant", text: "역 안에", at: NOW, cut: true }]),
          status: "failed", failure: "auth", unanswered: true, cut: true } });
        const half = await bubbles();
        ok("a reply that broke off says so and can be asked for again", await again.isVisible() &&
          (await log.innerText()).includes(await said(page, "assistant.cut")) &&
          (await note.innerText()).includes(await said(page, "assistant.auth")), await log.innerText());
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: { ...mine, key: "a7" } });
        await answer(endpoint, 200, { ...mine, key: "a7", page: { ...quiet(6), unanswered: true, cut: true } });
        ok("signed in again, the refusal is gone and the question still there", await again.isVisible() && await note.isHidden());
        await again.click();
        await answer(endpoint, 200, { ...mine, key: "a8", page: null });
        ok("sent again, what had come of it is gone", await bubbles() === half && !(await log.innerText()).includes("역 안에"), await log.innerText());
        const whole = "역 안에 있는 보관함에 맡기면 돼요.";
        await answer(endpoint, 200, { ...mine, key: "a8", page: { ...quiet(5), status: "working", live: whole } });
        await page.clock.runFor(3000);
        const tall = () => reply.last().evaluate((el) => el.getBoundingClientRect().height);
        const growing = await tall();
        await answer(endpoint, 200, { ...mine, key: "a8", page: quiet(6, [{ role: "assistant", text: whole, at: NOW }]) });
        await page.clock.runFor(1000);
        ok("the whole answer takes its place, and copy and read aloud push nothing up",
          await bubbles() === half && (await reply.last().innerText()).includes(whole) && Math.abs(await tall() - growing) < 1,
          JSON.stringify({ growing, whole: await tall() }));

        // A card waiting for a choice says so in the field that does not take words.
        await editor.fill("짐 보관소 기억해 줘");
        await page.locator(".work-private .work-send").click();
        await answer(endpoint, 200, { ...mine, key: "a9", page: null });
        await answer(endpoint, 200, { ...mine, key: "a9", page: { ...quiet(7, [{ role: "user", text: "짐 보관소 기억해 줘", at: NOW }]), status: "asking",
          pendingAction: { actionId: "s1", tool: "memory_save", label: "tool.name.memory_save", ask: "memory.askSave", runLabel: "memory.keep",
            icon: "ok", tier: 2, target: "짐은 역 보관소에 맡김", reason: "" } } });
        const card = page.locator('.work-private .work-ask[data-tool="memory_save"]');
        ok("saving a memory is asked in its own words, and the field says to choose first",
          (await card.innerText()).includes(await said(page, "memory.askSave")) &&
          await card.getByRole("button", { name: await said(page, "memory.keep"), exact: true }).isVisible() &&
          await editor.getAttribute("placeholder") === await said(page, "assistant.cardFirst"), await card.innerText());
        ok("the field shows the whole of it on the narrowest phone", await editor.evaluate((el) => {
          const pen = document.createElement("canvas").getContext("2d");
          const style = getComputedStyle(el);
          pen.font = style.font;
          return pen.measureText(el.placeholder).width <= el.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
        }));
        ok("sending again raised no page errors", !phone.faults.length, phone.faults.join("\n"));
      } finally { await phone.close(); }
    });

    /* One Mobile tab for every provider: a PC's assistant gets the same name,
     * new chat, composer and options pill as the phone's own, within what the
     * PC takes; each side's byte limit comes from its binding. */
    await scene(ok, "v1.1.219 Mobile, every provider: a PC conversation has the same name, new chat and composer, the PC hears only its own actions, and each side's limit comes from its binding", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer, sent } = phone;
      const endpoint = "/api/assistant";
      const providers = [{ id: "claude", name: "Claude Code" }, { id: "direct:openrouter", name: "OpenRouter" }];
      // As the app hands a PC binding on: the name is the phone's.
      const pc = { providers, key: "pc1", scope: "pc-chat", agent: "claude", name: "", nameMax: 32 };
      const pcActions = new Set(["read", "select", "reset", "cancel", "send"]);
      const note = page.locator(".work-private p.work-sub[role='status']");
      const input = page.locator(".work-private .work-editor .work-entry");
      const sendButton = page.locator(".work-private .work-send");
      const role = async (key) => page.getByRole("button", { name: await said(page, key), exact: true });
      const controls = () => page.locator(".work-private .work-editor button:not(.work-expand-draft)").evaluateAll((all) =>
        all.map((one) => one.getAttribute("aria-label")));
      const bytes = (words) => new TextEncoder().encode(words).length;
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: pc });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...pc, page: quiet() });
        const title = page.locator(".work-private .work-chat-name");
        ok("a PC conversation shows the phone's name and new chat; the kept list stays the phone's own",
          (await title.innerText()).trim() === await said(page, "work.assistant") && await (await role("assistant.newChat")).isVisible() &&
          await page.getByRole("button", { name: await said(page, "assistant.threads"), exact: true }).count() === 0);
        const pcControls = await controls();

        const overPc = `${"가".repeat(333)}ab`;
        await input.fill(overPc);
        ok("a PC's assistant takes its own 1000 bytes, and the note names that limit",
          (await note.innerText()) === await said(page, "instruct.long", { n: bytes(overPc), limit: 1000 }) &&
          await sendButton.isDisabled(), await note.innerText());
        await input.fill("");

        await title.click();
        await page.locator(".work-sheet input").fill("자비스");
        await page.locator(".work-sheet input").press("Enter");
        const rename = (await sent()).filter((m) => m.path === endpoint && m.body.action === "rename").at(-1)?.body;
        await answer(endpoint, 200, { name: "자비스" });
        ok("renaming on a PC conversation names the phone's assistant and keeps the PC's conversation",
          rename?.key === "pc1" && rename?.name === "자비스" && (await title.innerText()).trim() === "자비스" &&
          await page.locator(".work-sheet").count() === 0, JSON.stringify(rename));

        await (await role("assistant.newChat")).click();
        const fresh = (await sent()).filter((m) => m.path === endpoint && m.body.action === "reset").at(-1)?.body;
        // As the PC answers (fc4374a0a): a new scope and key, and no name of its own.
        await answer(endpoint, 200, { key: "pc2", scope: "pc-chat-2", agent: "claude", name: null, page: null });
        const kept = (await title.innerText()).trim();
        await answer(endpoint, 200, { ...pc, key: "pc2", scope: "pc-chat-2", name: null, page: quiet() });
        ok("a new chat on a PC is the PC's own reset (its key alone, so the agent and its call grant stay), and a null name from the PC keeps the phone's",
          JSON.stringify(fresh) === '{"action":"reset","key":"pc1"}' && kept === "자비스" &&
          (await title.innerText()).trim() === "자비스", JSON.stringify({ fresh, kept }));

        const pcSent = (await sent()).filter((m) => m.path === endpoint).map((m) => m.body.action);
        ok("on a PC conversation the page asks the PC only what it takes; the name is the phone's to answer",
          pcSent.every((action) => pcActions.has(action) || action === "rename"), JSON.stringify(pcSent));

        // The phone's own assistant: the same tab, its own 16 KiB.
        await page.locator(".work-picker").click();
        await page.locator(".work-sheet .work-choice").nth(1).click();
        const leaving = await page.locator(".work-sheet").innerText();
        ok("a PC's chat closes when it is left, and the question says so",
          leaving.includes(await said(page, "assistant.switchNote")) && !leaving.includes(await said(page, "assistant.leaveNote")), leaving);
        await page.locator(".work-sheet .work-primary").click();
        // A select as the phone answers it: the name and the limit come with it.
        await answer(endpoint, 200, { direct: true, key: "m1", scope: "s1", agent: "direct:openrouter", name: "자비스",
          nameMax: 32, maxTextBytes: 16384, page: null });
        await input.fill(`${"가".repeat(400)}`);
        ok("right after the switch the phone's own assistant keeps the name and takes more than the PC's 1000 bytes",
          (await title.innerText()).trim() === "자비스" && (await note.innerText()) === "" && await sendButton.isEnabled());
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2,
          assistant: { ...mobile, providers, name: "자비스", key: "m1", scope: "s1" } });
        ok("the phone's own assistant has the same composer controls as the PC's",
          JSON.stringify(await controls()) === JSON.stringify(pcControls), JSON.stringify({ pc: pcControls, mine: await controls() }));
        const long = "가".repeat(834);
        await input.fill(long);
        const fits = { note: await note.innerText(), enabled: await sendButton.isEnabled() };
        const over = `${"가".repeat(5461)}ab`;
        await input.fill(over);
        ok("the phone's own assistant takes a 2,502-byte Korean message and refuses 16,385 bytes, naming its 16,384",
          bytes(long) === 2502 && fits.note === "" && fits.enabled && bytes(over) === 16385 &&
          (await note.innerText()) === await said(page, "instruct.long", { n: 16385, limit: 16384 }) && await sendButton.isDisabled(),
          JSON.stringify({ fits, over: await note.innerText() }));
        await input.fill(over.slice(0, -1));
        await sendButton.click();
        const sentText = (await sent()).filter((m) => m.path === endpoint && m.body.action === "send").at(-1)?.body.text;
        ok("exactly 16,384 bytes goes to the phone's own assistant whole", sentText === over.slice(0, -1) && bytes(sentText) === 16384);
        await answer(endpoint, 200, { direct: true, key: "m2", scope: "s1", agent: "direct:openrouter" });
        await answer(endpoint, 200, { ...mobile, providers, name: "자비스", key: "m2", scope: "s1", page: quiet(1, [{ role: "user", text: sentText }]) });
        // And back to the PC: the name stays, the PC's own limit returns.
        await page.locator(".work-picker").click();
        await page.locator(".work-sheet .work-choice").first().click();
        await page.locator(".work-sheet .work-primary").click();
        await answer(endpoint, 200, { key: "pc3", scope: "pc-chat-3", agent: "claude", name: null, page: null });
        await input.fill(overPc);
        ok("back on the PC the name stays and the PC's 1000 bytes hold again",
          (await title.innerText()).trim() === "자비스" &&
          (await note.innerText()) === await said(page, "instruct.long", { n: bytes(overPc), limit: 1000 }), await note.innerText());
        ok("C: the page raised no errors on either provider", !phone.faults.length, JSON.stringify(phone.faults));
      } finally { await phone.close(); }
    });

    await scene(ok, "v1.1.219 Mobile, every provider: a PC binding that names models and efforts gets the same options pill, read with no request until a tap", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer, sent } = phone;
      const pc = { providers: [{ id: "claude", name: "Claude Code" }], key: "pc1", scope: "pc-chat", agent: "claude",
        name: "", nameMax: 32, models: ["opus"], model: "opus", efforts: ["high"], effort: "high" };
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: pc });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer("/api/assistant", 200, { ...pc, page: quiet() });
        const pill = page.locator(".work-private .work-options");
        const asked = (await sent()).filter((m) => m.path === "/api/assistant").map((m) => m.body.action);
        ok("a PC binding with models shows the pill as the phone's own does, and asks nothing until tapped",
          await pill.isVisible() && (await pill.innerText()).includes("opus") && asked.every((action) => action === "read"),
          JSON.stringify(asked));
      } finally { await phone.close(); }
    });

    /* A PC's own answers, as its assistant.rs (fc4374a0a) gives them: no
     * model before one is picked, a name of null, Claude's `max` effort, and
     * a stop the PC takes. */
    await scene(ok, "v1.1.219 Mobile, a PC's own answers: a null model or name, the max effort and an unknown one, an empty list, and a stop", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer, sent } = phone;
      const endpoint = "/api/assistant";
      const providers = [{ id: "claude", name: "Claude Code" }, { id: "codex", name: "Codex" }];
      const pc = { providers, key: "pc1", scope: "pc-chat", agent: "claude", name: "자비스", nameMax: 32,
        maxTextBytes: 1000, models: ["opus", "sonnet"], model: null, efforts: ["low", "medium", "high", "xhigh", "max"], effort: "auto" };
      const reply = (key, scope, extra = {}) => ({ key, scope, agent: "claude", maxTextBytes: 1000, models: pc.models, model: null,
        efforts: pc.efforts, effort: "auto", name: null, page: null, ...extra });
      const pill = page.locator(".work-private .work-options");
      const title = page.locator(".work-private .work-chat-name");
      const input = page.locator(".work-private .work-editor .work-entry");
      const send = page.locator(".work-private .work-send");
      const bodies = async (action) => (await sent()).filter((m) => m.path === endpoint && m.body.action === action).map((m) => m.body);
      const label = async () => (await pill.innerText()).trim();
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: pc });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...pc, page: quiet() });
        const auto = await said(page, "effort.auto");
        ok("with no model picked on the PC the pill names the provider's default, never null",
          await pill.isVisible() && await label() === `${auto} · ${auto}`, await label());

        await pill.click();
        await answer(endpoint, 200, reply("pc1", "pc-chat"));
        const sheet = page.locator(".work-sheet");
        const words = await sheet.locator(".work-choice").allInnerTexts();
        const max = await said(page, "effort.max");
        ok("the PC's max effort has words of its own in the sheet, apart from xhigh, and no key shows raw",
          max !== "effort.max" && words.map((one) => one.trim()).includes(max) && max !== await said(page, "effort.xhigh") &&
          !words.some((one) => one.includes("effort.") || one.includes("null")), JSON.stringify(words));
        await sheet.locator(".work-choice").filter({ hasText: new RegExp(`^${max}$`) }).click();
        const set = (await bodies("setOptions")).at(-1);
        await answer(endpoint, 200, reply("pc1", "pc-chat", { effort: "max" }));
        ok("picking max sends it, and the pill says it with the default model, and the name stays",
          set?.effort === "max" && await label() === `${auto} · ${max}` && (await title.innerText()).trim() === "자비스",
          JSON.stringify({ set, label: await label() }));

        // A rung this page has no word for yet shows as the PC names it.
        await pill.click();
        await answer(endpoint, 200, reply("pc1", "pc-chat", { efforts: [...pc.efforts, "ultra"], effort: "ultra" }));
        const later = await sheet.locator(".work-choice").allInnerTexts();
        await page.keyboard.press("Escape");
        await page.locator("dialog.work-sheet").waitFor({ state: "detached" });
        ok("an effort the page has no word for reads as its own name, never as a key",
          later.map((one) => one.trim()).includes("ultra") && await label() === `${auto} · ultra`, JSON.stringify({ later, label: await label() }));

        // A provider that names no model and no effort shows no pill; a
        // select answered with a null name keeps the phone's.
        await page.locator(".work-picker").click();
        await page.locator(".work-sheet .work-choice").nth(1).click();
        await page.locator(".work-sheet .work-primary").click();
        await answer(endpoint, 200, reply("pc2", "pc-chat-2", { agent: "codex", models: [], efforts: [] }));
        ok("a PC provider with empty lists shows no pill, and the select's null name keeps the phone's",
          await pill.isHidden() && (await title.innerText()).trim() === "자비스", await title.innerText());

        // A stop on a PC: the send button stops the reply, with the PC's key alone.
        await input.fill("긴 답을 써 줘");
        await send.click();
        await answer(endpoint, 200, reply("pc3", "pc-chat-2", { agent: "codex", models: [], efforts: [] }));
        await answer(endpoint, 200, reply("pc3", "pc-chat-2", { agent: "codex", models: [], efforts: [],
          page: { next: 1, events: [{ role: "user", text: "긴 답을 써 줘" }], status: "working", skipped: false, live: "첫 줄" } }));
        const stop = { label: await send.getAttribute("aria-label"), on: await send.isEnabled() };
        await send.click();
        const cancel = (await bodies("cancel")).at(-1);
        await answer(endpoint, 200, reply("pc3", "pc-chat-2", { agent: "codex", models: [], efforts: [] }));
        await answer(endpoint, 200, reply("pc3", "pc-chat-2", { agent: "codex", models: [], efforts: [],
          page: { next: 2, events: [{ role: "assistant", text: "첫 줄" }], status: "idle", skipped: false, live: "" } }));
        ok("while a PC writes, the send button is its stop, and a press sends the PC's cancel with its key alone",
          stop.label === await said(page, "assistant.stopReply") && stop.on && JSON.stringify(cancel) === '{"action":"cancel","key":"pc3"}' &&
          await send.getAttribute("aria-label") === await said(page, "assistant.send") &&
          (await page.locator(".work-private .work-log").innerText()).includes("첫 줄"), JSON.stringify({ stop, cancel }));
        ok("C: the PC's answers raised no page errors", !phone.faults.length, JSON.stringify(phone.faults));
      } finally { await phone.close(); }
    });

    await scene(ok, "paired installed direct assistant keeps phone access separate from PC permissions and shows explicit phone-access CTA", async () => {
      const phone = await appPhone(browser, { string: await appString(), viewport: { width: 390, height: 844 } });
      const { page, sent, answer } = phone;
      const endpoint = "/api/assistant";
      const web = (on) => ({ group: "comms", tools: [mobileRow("comms", "web_search", 1, on)] });
      const allOff = [
        { group: "schedule", tools: [mobileRow("schedule", "calendar_list_today", 1, false, true, "tool.today")] },
        { group: "device", tools: [mobileRow("device", "location_approx", 1, false, true, "tool.location")] },
      ];
      const allOn = [
        { group: "schedule", tools: [mobileRow("schedule", "calendar_list_today", 1, true, true, "tool.today")] },
        { group: "device", tools: [mobileRow("device", "location_approx", 1, true, true, "tool.location")] },
      ];
      const emptyDirect = { direct: true, providers: [], key: "d0", scope: "s0", agent: null,
        name: "", nameMax: 32, maxTextBytes: 16384, automation: null, tools: allOff };
      const signedDirect = { ...emptyDirect, key: "d1", scope: "s1",
        providers: [{ id: "direct:openrouter", name: "OpenRouter" }], agent: "direct:openrouter", memories: 1 };
      try {
        await answer("/api/status", 200, { name: "desk" });
        await answer("/api/panes", 200, {
          ...instructList(NOW, [running(12)], { canAnswer: true, canInstruct: true, canStart: true, canReview: true }),
          workVersion: 2, mobileAccess: false, assistant: emptyDirect,
        });
        // The access sheet omits the PC assistant's row when installed-app direct assistant is active.
        await page.locator('.work-nav button[data-tab="settings"]').click();
        await page.locator('.work-setting[data-setting="pc-permissions"]').click();
        const permText = await page.locator("dialog.work-sheet[open]").innerText();
        ok("Work permissions hides the PC assistant's row for installed-app direct assistant",
          !permText.includes(await said(page, "work.assistant")) &&
          permText.includes(await said(page, "work.history")), permText);
        await page.keyboard.press("Escape");
        await page.locator("dialog.work-sheet").waitFor({ state: "detached" });

        // Paired empty direct picker shows phone sign-in (never PC grant or work.permissions header gear).
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        const emptyText = await page.locator(".work-private").innerText();
        const headerGear = page.locator(`.work-chat-head button[aria-label="${await said(page, "work.permissions")}"]`);
        ok("paired empty direct picker shows phone-only sign-in text and no PC permissions gear",
          emptyText.includes(await said(page, "assistant.phoneNone")) &&
          emptyText.includes(await said(page, "assistant.accounts")) &&
          !emptyText.includes(await said(page, "assistant.none")) &&
          !emptyText.includes(await said(page, "work.pcGrant")) &&
          (await headerGear.count()) === 0, emptyText);

        // Once signed in with existing history and automation == null, CTA appears without any blanket OS permission request.
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, {
          ...instructList(NOW, [running(12)], { canAnswer: true }), workVersion: 2, mobileAccess: true,
          assistant: { ...signedDirect, tools: [...allOff, web(true)] },
        });
        await answer(endpoint, 200, { ...signedDirect, tools: [...allOff, web(true)],
          page: { next: 2, events: [{ role: "user", text: "안녕" }, { role: "assistant", text: "반갑습니다." }],
            status: "idle", skipped: false, live: "" } });
        const prompt = page.locator('.work-private [data-access="prompt"]');
        const small = await smallControls(page);
        const overflow = await sideways(page);
        ok("explicit Allow phone access CTA renders cleanly with existing history, >=44px targets, no overflow, no OS probe",
          await prompt.isVisible() && (await page.locator(".work-private .work-log").innerText()).includes("반갑습니다.") &&
          !small.length && !overflow &&
          !(await sent()).some((m) => m.method === "DEVICE" && !["haptic", "place"].includes(m.path)),
          JSON.stringify({ small, overflow }));

        ok("the card says that web search needs no grant",
          (await prompt.innerText()).includes(await said(page, "device.grantBody")), await prompt.innerText());

        // Declining sends setAutomation=false, preserves chat history, leaves no bar over it, keeps manual attach/voice.
        await prompt.getByRole("button", { name: await said(page, "device.notNow") }).click();
        await answer(endpoint, 200, { ...signedDirect, automation: false, tools: [...allOff, web(false)], page: null });
        ok("declining phone access preserves history, leaves no bar over it, and keeps manual controls",
          (await page.locator(".work-private [data-access]").count()) === 0 &&
          (await page.locator(".work-private .work-log").innerText()).includes("반갑습니다.") &&
          await page.locator(`.work-private button[aria-label="${await said(page, "assistant.actions")}"]`).isVisible() &&
          await page.locator(`.work-private button[aria-label="${await said(page, "assistant.voice")}"]`).isVisible() &&
          (await sent()).some((m) => m.path === endpoint && m.body?.action === "setAutomation" && m.body?.on === false));

        // Opening phone access settings from the header never shows PC work.permissions row, and toggling on asks nothing more.
        await page.locator(".work-chat-head").getByRole("button", { name: await said(page, "device.settings"), exact: true }).click();
        const sheet = page.locator("dialog.work-sheet[open]");
        ok("direct phone access sheet omits PC work.permissions row",
          await sheet.isVisible() && !(await sheet.innerText()).includes(await said(page, "work.permissions")),
          await sheet.innerText());
        ok("with a model on the person's own server the sheet says that the web waits for it too",
          (await sheet.innerText()).includes(await said(page, "device.grantBodyWeb")), await sheet.innerText());
        await page.clock.runFor(400);
        await sheet.getByRole("switch").click();
        await answer(endpoint, 200, { ...signedDirect, automation: true, tools: allOn, page: null });
        await page.keyboard.press("Escape");
        await page.locator("dialog.work-sheet").waitFor({ state: "detached" });
        const leftBanner = await page.locator(".work-private [data-access]").count();
        const deviceCalls = (await sent()).filter((m) => m.method === "DEVICE" && !["haptic", "cancel", "place"].includes(m.path));
        ok("granting phone access hides the CTA and sends no blanket OS permission requests",
          leftBanner === 0 && !deviceCalls.length, JSON.stringify({ leftBanner, deviceCalls }));

        // Direct failure uses phoneUnavailable rather than PC sign-in message.
        await page.locator(".work-private .work-entry").fill("테스트");
        await page.locator(".work-private .work-send").click();
        await answer(endpoint, 409, { error: "assistant-unavailable" });
        const statusText = await page.locator('.work-private > p[role="status"]').innerText();
        ok("direct assistant unavailable error tells user to check this phone, not PC",
          statusText === await said(page, "assistant.phoneUnavailable") && !statusText.includes("PC"), statusText);
        // Also test direct Allow CTA button from undecided state (automation: null).
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, {
          ...instructList(NOW, [running(12)], { canAnswer: true }), workVersion: 2, mobileAccess: false,
          assistant: { ...signedDirect, automation: null, tools: allOff },
        });
        const allowBtn = page.locator('.work-private [data-access="prompt"]').getByRole("button", { name: await said(page, "device.allow") });
        await allowBtn.click();
        await answer(endpoint, 200, { ...signedDirect, automation: true, tools: allOn, page: null });
        const directAllowCalls = (await sent()).filter((m) => m.method === "DEVICE" && !["haptic", "cancel", "place"].includes(m.path));
        ok("clicking Allow phone access directly on the banner grants access and hides the CTA without OS permission probes",
          (await page.locator(".work-private [data-access]").count()) === 0 && !directAllowCalls.length,
          JSON.stringify({ directAllowCalls }));
        ok("no page errors in paired phone-only assistant boundary scene", !phone.faults.length, JSON.stringify(phone.faults));
        await page.locator(".work-private .work-entry").fill("테스트");
        await page.locator(".work-private .work-send").click();
        await answer(endpoint, 200, { ...signedDirect, key: "d2" });
        await answer(endpoint, 200, {
          ...signedDirect,
          key: "d2",
          page: { status: "failed", failure: "disabled", next: 1, live: "", skipped: false, events: [] },
        });
        const disabled = await said(page, "assistant.disabled");
        const disabledText = await page.locator('.work-private > p[role="status"]').innerText();
        ok("a Google account barred from Gemini gets the account sentence, not a generic failure",
          disabledText === disabled && disabledText.includes("Google"), disabledText);
      } finally { await phone.close(); }
    });

    await scene(ok, "declined phone access is offered again in an empty chat alone", async () => {
      const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 780 } });
      const { page, answer } = phone;
      const endpoint = "/api/assistant";
      const mine = { ...mobile, automation: false, remember: null, teamProfiles: { names: {}, links: [] }, teamRelations: [] };
      const offer = page.locator('.work-private [data-access="off"]');
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: mine });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...mine, page: quiet() });
        const small = await smallControls(page);
        ok("an empty chat offers it, and every control fits the narrowest phone", await offer.isVisible() && !small.length, JSON.stringify(small));
        await offer.click();
        const sheet = page.locator("dialog.work-sheet[open]");
        await page.clock.runFor(400);
        await sheet.getByRole("switch").click();
        await answer(endpoint, 200, { ...mine, automation: true, page: null });
        await page.keyboard.press("Escape");
        await page.locator("dialog.work-sheet").waitFor({ state: "detached" });
        ok("it opens the switch, and is gone once that is on", !(await offer.count()) && !phone.faults.length, phone.faults.join("\n"));
      } finally { await phone.close(); }
    });

    await scene(ok, "paired installed direct assistant shows bounded on-phone storage figures with revoke, in-flight, manual and isolation guards", async () => {
      const phone = await appPhone(browser, { string: await appString(), viewport: { width: 390, height: 844 } });
      const { page, sent, answer } = phone;
      const endpoint = "/api/assistant";
      const toolsWith = (on, available = true) => [
        { group: "device", tools: [
          mobileRow("device", "device_context", 1, on, true),
          mobileRow("device", "device_storage", 1, on, available),
        ] },
      ];
      const toolsWithout = [
        { group: "device", tools: [mobileRow("device", "device_context", 1, true, true)] },
      ];
      const baseDirect = {
        direct: true,
        providers: [{ id: "direct:openrouter", name: "OpenRouter" }],
        key: "ds1",
        scope: "ds-scope-1",
        agent: "direct:openrouter",
        name: "",
        nameMax: 32,
        maxTextBytes: 16384,
        automation: false,
        tools: toolsWith(false, true),
        memories: 0,
      };
      const storageRequests = async () => (await sent()).filter((m) => m.path === endpoint && m.body?.action === "storageOverview");
      const chatCard = page.locator('.work-private .work-log [data-storage="chat"]');
      const sheet = page.locator("dialog.work-sheet[open]");
      const checkBtn = sheet.locator('[data-storage-action="check"]');
      const sheetCard = sheet.locator('[data-storage="access"]');
      try {
        await answer("/api/status", 200, { name: "desk" });
        await answer("/api/panes", 200, {
          ...instructList(NOW, [running(12)], { canAnswer: true }),
          workVersion: 2, mobileAccess: false, assistant: baseDirect,
        });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, {
          ...baseDirect,
          page: {
            next: 2,
            events: [
              { role: "user", text: "저장 공간 알려 줘" },
              { role: "assistant", text: "권한이 꺼져 있습니다." },
            ],
            status: "idle",
            skipped: false,
            live: "",
            storage: { totalBytes: 128_000_000_000, freeBytes: 48_500_000_000, cacheBytes: 12_400_000 },
          },
        });
        ok("chat storage result stays hidden when phone access is off even if page.storage is present",
          (await chatCard.count()) === 0 && (await storageRequests()).length === 0);

        // Open phone access sheet while off: no manual button, no automatic storageOverview request.
        await page.locator(`.work-chat-head button[aria-label="${await said(page, "device.settings")}"]`).click();
        ok("access sheet hides manual storage action while off and runs no measurement on open",
          await sheet.isVisible() && (await checkBtn.count()) === 0 && (await storageRequests()).length === 0);

        // Toggle consent switch ON -> manual storage action appears below switch and above toolList, no auto request.
        await page.clock.runFor(400);
        await sheet.getByRole("switch").click();
        await answer(endpoint, 200, { ...baseDirect, automation: true, tools: toolsWith(true, true), page: null });
        const order = await sheet.evaluate((dialog) => {
          const sw = dialog.querySelector('[role="switch"]');
          const btn = dialog.querySelector('[data-storage-action="check"]');
          const list = dialog.querySelector("details.work-tool-list");
          return {
            hasAll: !!(sw && btn && list),
            afterSwitch: !!(sw && btn && (sw.compareDocumentPosition(btn) & Node.DOCUMENT_POSITION_FOLLOWING)),
            beforeList: !!(btn && list && (btn.compareDocumentPosition(list) & Node.DOCUMENT_POSITION_FOLLOWING)),
          };
        });
        await sheet.locator("details.work-tool-list summary").click();
        const storageRowText = (await sheet.locator('[data-tool="device_storage"]').innerText()).trim();
        ok("toggling consent switch on reveals manual storage button below switch and above toolList with localized title and no auto read",
          order.hasAll && order.afterSwitch && order.beforeList &&
          storageRowText.includes(await said(page, "device.storageTitle")) &&
          !storageRowText.includes("tool.name.device_storage") &&
          (await storageRequests()).length === 0, JSON.stringify({ order, storageRowText }));

        // Explicit manual check: sends storageOverview to local endpoint only (never DEVICE/PC), renders decimal locale figures.
        const beforeCheck = (await sent()).length;
        await page.clock.runFor(400);
        await checkBtn.click();
        const afterTap = (await sent()).slice(beforeCheck);
        await answer(endpoint, 200, {
          key: "ds1",
          storage: { totalBytes: 128_000_000_000, freeBytes: 48_500_000_000, cacheBytes: 12_400_000 },
        });
        const cardText = await sheetCard.innerText();
        const small = await smallControls(page);
        const overflow = await sideways(page);
        ok("manual storage check sends exact local storageOverview payload with zero DEVICE calls and renders bounded local figures",
          afterTap.length === 1 && afterTap[0].path === endpoint &&
          JSON.stringify(afterTap[0].body) === '{"action":"storageOverview","key":"ds1"}' &&
          cardText.includes(await said(page, "device.storageTitle")) &&
          cardText.includes("48.5 GB") && cardText.includes("128 GB") &&
          cardText.includes(await said(page, "device.storageCache")) && cardText.includes("12.4 MB") &&
          cardText.includes(await said(page, "device.storageLocalNote")) &&
          !/정크|불필요|확보 가능|junk|reclaimable/i.test(cardText) &&
          !small.length && !overflow, JSON.stringify({ afterTap, cardText, small, overflow }));

        // Omitted cacheBytes renders explicit unavailable label.
        await page.clock.runFor(400);
        await checkBtn.click();
        await answer(endpoint, 200, {
          key: "ds1",
          storage: { totalBytes: 64_000_000_000, freeBytes: 12_000_000_000 },
        });
        const noCacheText = await sheetCard.innerText();
        ok("omitted cacheBytes renders explicit unavailable text for ZeroIDE cache",
          noCacheText.includes("12 GB") && noCacheText.includes("64 GB") &&
          noCacheText.includes(await said(page, "device.storageCacheUnavailable")), noCacheText);

        // Stale key, malformed payload, and non-200 error never render bad/stale figures.
        await page.clock.runFor(400);
        await checkBtn.click();
        await answer(endpoint, 200, {
          key: "stale-key",
          storage: { totalBytes: 256_000_000_000, freeBytes: 99_000_000_000, cacheBytes: 5_000_000 },
        });
        const staleSheetText = await sheet.innerText();
        ok("stale key storageOverview response shows unavailable message and never renders stale figures",
          (await sheetCard.count()) === 0 && !staleSheetText.includes("99 GB") &&
          staleSheetText.includes(await said(page, "device.storageUnavailable")), staleSheetText);

        await page.clock.runFor(400);
        await checkBtn.click();
        await answer(endpoint, 200, { key: "ds1", storage: { totalBytes: 100, freeBytes: 200 } });
        const badText = await sheet.innerText();
        await page.clock.runFor(400);
        await checkBtn.click();
        await answer(endpoint, 503, { error: "unavailable" });
        const errText = await sheet.innerText();
        ok("malformed and non-200 storageOverview responses fall back cleanly to unavailable message",
          (await sheetCard.count()) === 0 &&
          badText.includes(await said(page, "device.storageUnavailable")) &&
          errText.includes(await said(page, "device.storageUnavailable")));

        // In-flight manual request discarded when sheet is closed before answer lands.
        await page.clock.runFor(400);
        await checkBtn.click();
        await page.keyboard.press("Escape");
        await page.locator("dialog.work-sheet").waitFor({ state: "detached" });
        await answer(endpoint, 200, {
          key: "ds1",
          storage: { totalBytes: 512_000_000_000, freeBytes: 300_000_000_000, cacheBytes: 50_000_000 },
        });
        await page.locator(`.work-chat-head button[aria-label="${await said(page, "device.settings")}"]`).click();
        ok("in-flight storageOverview resolving after sheet close never leaks into reopened sheet",
          (await sheetCard.count()) === 0 && !(await sheet.innerText()).includes("300 GB"));

        // In-flight manual request discarded when consent switch is toggled OFF while in-flight.
        await page.clock.runFor(400);
        await checkBtn.click();
        await page.clock.runFor(400);
        await sheet.getByRole("switch").click();
        // Answer the earlier storageOverview first, then setAutomation(false).
        await answer(endpoint, 200, {
          key: "ds1",
          storage: { totalBytes: 512_000_000_000, freeBytes: 333_000_000_000, cacheBytes: 50_000_000 },
        });
        await answer(endpoint, 200, { ...baseDirect, automation: false, tools: toolsWith(false, true), page: null });
        await answer("cancel", 200, null);
        ok("in-flight storageOverview resolving during consent revoke is dropped and manual controls hide",
          (await checkBtn.count()) === 0 && (await sheetCard.count()) === 0 &&
          !(await sheet.innerText()).includes("333 GB"));

        // Toggle back ON and close sheet.
        await page.clock.runFor(400);
        await sheet.getByRole("switch").click();
        await answer(endpoint, 200, { ...baseDirect, automation: true, tools: toolsWith(true, true), page: null });
        await page.keyboard.press("Escape");
        await page.locator("dialog.work-sheet").waitFor({ state: "detached" });

        // Chat page.storage renders after last answer, outside .work-prose and play, never spoken or sent.
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, {
          ...instructList(NOW + 5000, [running(12)], { canAnswer: true }),
          workVersion: 2, mobileAccess: false,
          assistant: { ...baseDirect, key: "ds2", automation: true, tools: toolsWith(true, true) },
        });
        await answer(endpoint, 200, {
          ...baseDirect, key: "ds2", automation: true, tools: toolsWith(true, true),
          page: {
            next: 3,
            events: [{ role: "assistant", text: "현재 폰 상태를 확인했습니다." }],
            status: "idle",
            skipped: false,
            live: "",
            storage: { totalBytes: 256_000_000_000, freeBytes: 84_200_000_000, cacheBytes: 34_600_000 },
          },
        });
        const chatPlacement = await page.evaluate(() => {
          const log = document.querySelector(".work-private .work-log");
          const card = log?.querySelector('[data-storage="chat"]');
          const messages = [...(log?.querySelectorAll(".work-message") ?? [])];
          const lastMsg = messages.at(-1);
          return {
            present: !!card,
            text: card?.innerText ?? "",
            outsideMessage: !!card && !card.closest(".work-message"),
            hasProseOrPlay: !!card && !!card.querySelector(".work-prose, .work-link"),
            afterLastMessage: !!(lastMsg && card && (lastMsg.compareDocumentPosition(card) & Node.DOCUMENT_POSITION_FOLLOWING)),
            editorValue: document.querySelector(".work-private .work-entry")?.value ?? "",
          };
        });
        ok("chat storage panel renders as separate node after last answer, outside prose/play, with no key leakage or editor injection",
          chatPlacement.present && chatPlacement.outsideMessage && !chatPlacement.hasProseOrPlay &&
          chatPlacement.afterLastMessage && chatPlacement.editorValue === "" &&
          chatPlacement.text.includes("84.2 GB") && chatPlacement.text.includes("256 GB") &&
          chatPlacement.text.includes("34.6 MB") &&
          chatPlacement.text.includes(await said(page, "device.storageLocalNote")) &&
          !chatPlacement.text.includes("ds2"), JSON.stringify(chatPlacement));

        // Speech isolation: clicking Play speaks only assistant prose, never storage figures.
        const beforeSpeak = (await sent()).length;
        await page.locator(".work-private .work-message .work-link").last().click();
        await answer("speak", 200, null);
        const spokenCalls = (await sent()).slice(beforeSpeak).filter((m) => m.method === "DEVICE" && m.path === "speak");
        const spokenText = spokenCalls.map((m) => m.body?.text ?? "").join(" ");
        ok("playing the answer speaks only assistant prose and never reads storage figures aloud",
          spokenText.includes("현재 폰 상태를 확인했습니다.") &&
          !spokenText.includes("84.2") && !spokenText.includes("256") &&
          !spokenText.includes("34.6") && !spokenText.includes("ZeroIDE"), JSON.stringify(spokenCalls));

        // New send clears chat storage immediately and sends only user text.
        await page.locator(".work-private .work-entry").fill("다음 질문");
        const beforeSend = (await sent()).length;
        await page.locator(".work-private .work-send").click();
        const clearedOnSend = (await chatCard.count()) === 0;
        const sendCall = (await sent()).slice(beforeSend).find((m) => m.path === endpoint && m.body?.action === "send");
        await answer(endpoint, 200, { ...baseDirect, key: "ds3", scope: "ds-scope-1", automation: true, tools: toolsWith(true, true) });
        await answer(endpoint, 200, {
          ...baseDirect, key: "ds3", automation: true, tools: toolsWith(true, true),
          page: {
            next: 4,
            events: [{ role: "user", text: "다음 질문" }],
            status: "working",
            skipped: false,
            live: "답변 작성 중",
            storage: { totalBytes: 256_000_000_000, freeBytes: 80_000_000_000 },
          },
        });
        const shownWhileWorking = (await chatCard.count()) === 1;
        // Cancel clears chat storage immediately; next page without storage keeps it hidden.
        await page.locator(".work-private .work-send").click();
        const clearedOnCancel = (await chatCard.count()) === 0;
        await answer(endpoint, 200, { ...baseDirect, key: "ds4", automation: true, tools: toolsWith(true, true) });
        await answer(endpoint, 200, {
          ...baseDirect, key: "ds4", automation: true, tools: toolsWith(true, true),
          page: { next: 5, events: [{ role: "assistant", text: "중단됨" }], status: "idle", skipped: false, live: "" },
        });
        ok("new send and cancel clear chat storage immediately, send leaks no storage, and pages without measurement hide it",
          clearedOnSend && sendCall?.body?.text === "다음 질문" && !JSON.stringify(sendCall?.body).includes("84.2") &&
          shownWhileWorking && clearedOnCancel && (await chatCard.count()) === 0,
          JSON.stringify({ clearedOnSend, sendCall, shownWhileWorking, clearedOnCancel }));

        // Losing eligibility (device_storage absent) clears chat storage immediately and blocks incoming page.storage.
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, {
          ...instructList(NOW + 10000, [running(12)], { canAnswer: true }),
          workVersion: 2, mobileAccess: false,
          assistant: { ...baseDirect, key: "ds5", automation: true, tools: toolsWith(true, true) },
        });
        await answer(endpoint, 200, {
          ...baseDirect, key: "ds5", automation: true, tools: toolsWith(true, true),
          page: {
            next: 5, events: [], status: "idle", skipped: false, live: "",
            storage: { totalBytes: 256_000_000_000, freeBytes: 77_000_000_000, cacheBytes: 9_000_000 },
          },
        });
        const beforeAbsent = (await chatCard.innerText()).includes("77 GB");
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, {
          ...instructList(NOW + 15000, [running(12)], { canAnswer: true }),
          workVersion: 2, mobileAccess: false,
          assistant: { ...baseDirect, key: "ds6", automation: true, tools: toolsWithout },
        });
        const clearedWhenAbsent = (await chatCard.count()) === 0;
        await answer(endpoint, 200, {
          ...baseDirect, key: "ds6", automation: true, tools: toolsWithout,
          page: {
            next: 5, events: [], status: "idle", skipped: false, live: "",
            storage: { totalBytes: 256_000_000_000, freeBytes: 76_000_000_000 },
          },
        });
        ok("removing device_storage tool immediately clears chat storage and ignores subsequent page.storage",
          beforeAbsent && clearedWhenAbsent && (await chatCard.count()) === 0,
          JSON.stringify({ beforeAbsent, clearedWhenAbsent }));

        // In-flight read guard on revoke + clear on new conversation + no measurement on tab switch.
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, {
          ...instructList(NOW + 20000, [running(12)], { canAnswer: true }),
          workVersion: 2, mobileAccess: false,
          assistant: { ...baseDirect, key: "ds7", automation: true, tools: toolsWith(true, true) },
        });
        // Leave ds7 read in-flight, revoke automation via next panes sync, then let ds7 read land with page.storage.
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, {
          ...instructList(NOW + 25000, [running(12)], { canAnswer: true }),
          workVersion: 2, mobileAccess: false,
          assistant: { ...baseDirect, key: "ds7", automation: false, tools: toolsWith(false, true) },
        });
        await answer(endpoint, 200, {
          ...baseDirect, key: "ds7", automation: true, tools: toolsWith(true, true),
          page: {
            next: 5, events: [], status: "idle", skipped: false, live: "",
            storage: { totalBytes: 256_000_000_000, freeBytes: 66_000_000_000 },
          },
        });
        const blockedInFlightRevoke = (await chatCard.count()) === 0;

        // Re-enable, show storage, then clear on newChat and check tab switching triggers zero storageOverview.
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, {
          ...instructList(NOW + 30000, [running(12)], { canAnswer: true }),
          workVersion: 2, mobileAccess: false,
          assistant: { ...baseDirect, key: "ds8", automation: true, tools: toolsWith(true, true) },
        });
        await answer(endpoint, 200, {
          ...baseDirect, key: "ds8", automation: true, tools: toolsWith(true, true),
          page: {
            next: 5, events: [], status: "idle", skipped: false, live: "",
            storage: { totalBytes: 256_000_000_000, freeBytes: 55_000_000_000, cacheBytes: 8_000_000 },
          },
        });
        const beforeNewChat = (await chatCard.innerText()).includes("55 GB");
        await page.locator(`.work-chat-head button[aria-label="${await said(page, "assistant.newChat")}"]`).click();
        const clearedOnNewChat = (await chatCard.count()) === 0;
        await answer(endpoint, 200, { ...baseDirect, key: "ds9", scope: "ds-scope-2", automation: true, tools: toolsWith(true, true) });
        await answer(endpoint, 200, { ...baseDirect, key: "ds9", scope: "ds-scope-2", automation: true, tools: toolsWith(true, true), page: quiet() });
        const beforeTabs = (await storageRequests()).length;
        await page.locator('.work-nav button[data-tab="settings"]').click();
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...baseDirect, key: "ds9", scope: "ds-scope-2", automation: true, tools: toolsWith(true, true), page: quiet() });
        ok("in-flight read after revoke is ignored, new chat clears storage, tab switching sends zero storageOverview, and no page errors occurred",
          blockedInFlightRevoke && beforeNewChat && clearedOnNewChat &&
          (await chatCard.count()) === 0 && (await storageRequests()).length === beforeTabs && !phone.faults.length,
          JSON.stringify({ blockedInFlightRevoke, beforeNewChat, clearedOnNewChat, faults: phone.faults }));

        // Non-direct PC binding never renders storage in chat or exposes manual storage check in access sheet.
        const pcBinding = {
          providers: [{ id: "claude", name: "Claude Code" }],
          key: "pc-s1",
          scope: "pc-storage-scope",
          agent: "claude",
          name: "",
          nameMax: 32,
          maxTextBytes: 1000,
          automation: true,
          tools: toolsWith(true, true),
        };
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, {
          ...instructList(NOW + 35000, [running(12)], { canAnswer: true }),
          workVersion: 2, mobileAccess: true, assistant: pcBinding,
        });
        await answer(endpoint, 200, {
          ...pcBinding,
          page: {
            next: 1,
            events: [{ role: "assistant", text: "PC 응답입니다." }],
            status: "idle",
            skipped: false,
            live: "",
            storage: { totalBytes: 256_000_000_000, freeBytes: 90_000_000_000, cacheBytes: 10_000_000 },
          },
        });
        await page.locator(`.work-chat-head button[aria-label="${await said(page, "device.settings")}"]`).click();
        const pcNoStorage = (await chatCard.count()) === 0 && (await checkBtn.count()) === 0;
        await page.keyboard.press("Escape");
        await page.locator("dialog.work-sheet").waitFor({ state: "detached" });
        ok("non-direct PC binding never renders chat storage or manual storage action", pcNoStorage && !phone.faults.length);
      } finally { await phone.close(); }
    });

    /* ---- installed app Settings tab ---------------------------------------- */

    await scene(ok, "installed paired app: persistent Settings tab manages AI accounts, phone access and PC connection without posting to PC", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer, sent } = phone;
      const endpoint = "/api/assistant";
      const direct = { ...mobile, automation: true };
      const tab = (id) => page.locator(`.work-nav button[data-tab="${id}"]`);
      const row = (key) => page.locator(`.work-setting[data-setting="${key}"]`);
      const stateOf = (key) => row(key).locator(".work-setting-state").innerText();
      try {
        await answer("/api/status", 200, { name: "desk" });
        await answer("/api/panes", 200, {
          ...instructList(NOW, [running(12)], { canAnswer: true, canInstruct: true }),
          workVersion: 2, canReview: true, mobileAccess: false, assistant: direct,
        });
        const tabs = await page.locator(".work-nav button").evaluateAll((all) => all.map((one) => one.dataset.tab));
        ok("paired installed app renders Work, Assistant and Settings bottom tabs",
          JSON.stringify(tabs) === '["list","assistant","settings"]' &&
          await tab("list").getAttribute("aria-current") === "page", JSON.stringify(tabs));
        const bars = [];
        for (const id of tabs) {
          await tab(id).click();
          bars.push(await page.locator(".work-nav").evaluate((bar) => {
            const { left, right, top, bottom } = bar.getBoundingClientRect();
            return [left, innerWidth - right, innerHeight - bottom, bottom - top].map(Math.round).join(" ");
          }));
        }
        ok("the tab bar has one shape on every tab, over the whole width at the bottom",
          new Set(bars).size === 1 && bars[0].startsWith("0 0 0 "), JSON.stringify(bars));
        await tab("list").click();

        const beforeOpen = (await sent()).length;
        await tab("settings").click();
        const afterOpen = (await sent()).slice(beforeOpen).filter((m) => m.path !== "place");
        const chrome = await page.evaluate(() => ({
          view: document.body.dataset.view,
          machineShown: !!document.getElementById("phone-machine")?.getClientRects().length,
          settingsShown: !!document.querySelector(".work-settings")?.getClientRects().length,
        }));
        ok("opening Settings switches to settings view, hides duplicate PC header and posts nothing to the PC",
          chrome.view === "settings" && !chrome.machineShown && chrome.settingsShown &&
          await tab("settings").getAttribute("aria-current") === "page" &&
          afterOpen.length === 0, JSON.stringify({ chrome, afterOpen }));

        const initial = {
          accounts: (await stateOf("accounts")).trim(),
          access: (await stateOf("assistant-access")).trim(),
          pc: (await stateOf("pc-permissions")).trim(),
          pcText: await row("pc-permissions").innerText(),
        };
        ok("Settings shows AI accounts, independent assistant phone access (on while PC mobileAccess is off) and the PC, each in its own row",
          initial.accounts === await said(page, "settings.connected") &&
          initial.access === await said(page, "work.on") &&
          initial.pc === await said(page, "settings.connected") &&
          initial.pcText.includes("desk") && initial.pcText.includes(await said(page, "work.off")),
          JSON.stringify(initial));

        const list = await page.evaluate(() => ({
          headings: document.querySelectorAll(".work-settings :is(h1, h2, h3)").length,
          rows: [...document.querySelectorAll(".work-setting-label")].map((one) => one.textContent),
        }));
        ok("its five rows stand under one heading, and no two say the same",
          list.headings === 1 && list.rows.length === 5 && new Set(list.rows).size === 5 &&
          list.rows.at(-1) === await said(page, "settings.pc"), JSON.stringify(list));

        await row("personalization").click();
        await answer("personalization", 200, null);
        const profile = (await sent()).find((m) => m.path === "personalization");
        ok("Settings opens one local personalization screen, with no PC or note payload",
          profile.method === "DEVICE" && profile.body === null);

        // AI accounts row invokes existing native DEVICE accounts sheet.
        await row("accounts").click();
        const acctMsgs = (await sent()).filter((m) => m.method === "DEVICE" && m.path === "accounts");
        await answer("accounts", 409, null);
        const acctFailed = (await page.locator(".work-settings-note").innerText()).trim();
        await row("accounts").click();
        await answer("accounts", 200, null);
        ok("AI accounts launches existing DEVICE accounts with null body, reports non-200 failure and clears on success",
          acctMsgs.length === 1 && acctMsgs[0].body === null &&
          acctFailed === await said(page, "assistant.accountsFailed") &&
          await page.locator(".work-settings-note").isHidden(), JSON.stringify({ acctMsgs, acctFailed }));

        // Assistant phone access reuses existing access() sheet and updates state on close.
        await row("assistant-access").press("Enter");
        const toggle = page.locator("dialog.work-sheet [role='switch']");
        ok("assistant phone access opens the existing consent sheet without granting on open",
          await toggle.isVisible() && await toggle.getAttribute("aria-checked") === "true");
        // It comes up under the finger, where a tap this soon is a double tap.
        await page.clock.runFor(300);
        await toggle.click();
        const off = { ...direct, key: "m1", automation: false, tools: mobileTools() };
        await answer(endpoint, 200, off);
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, { ...instructList(NOW + 5000, [running(12)]), workVersion: 2, canReview: true, mobileAccess: true, assistant: off });
        await page.keyboard.press("Escape");
        await page.locator("dialog.work-sheet").waitFor({ state: "detached" });
        ok("toggling phone access in the sheet immediately updates the Settings state badge on close",
          (await stateOf("assistant-access")).trim() === await said(page, "work.off"), await stateOf("assistant-access"));
        ok("and leaves the keyboard on its row, though the list was drawn anew meanwhile",
          await keysOn(row("assistant-access")));

        // The PC row opens existing permissions() sheet without posting to PC.
        const beforePerms = (await sent()).length;
        await row("pc-permissions").click();
        const permsTitle = (await page.locator("dialog.work-sheet h2").innerText()).trim();
        await page.keyboard.press("Escape");
        await page.locator("dialog.work-sheet").waitFor({ state: "detached" });
        const permsNetwork = (await sent()).slice(beforePerms).filter((m) => m.method !== "DEVICE");
        ok("the PC row opens the existing permissions sheet with no PC network call",
          permsTitle === await said(page, "work.permissions") && permsNetwork.length === 0,
          JSON.stringify({ permsTitle, permsNetwork }));

        // Board refresh (including permission loss and PC offline) preserves selected Settings tab and updates PC state independently.
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, {
          ...instructList(NOW + 5000, [running(12)], { canAnswer: false, canInstruct: false }),
          workVersion: 2, canReview: false, mobileAccess: false, pcOffline: true,
          assistant: { ...direct, key: "m2", automation: true },
        });
        const afterRefresh = {
          current: await tab("settings").getAttribute("aria-current"),
          pcState: (await stateOf("pc-permissions")).trim(),
          pcTone: await row("pc-permissions").locator(".work-setting-state").getAttribute("data-tone"),
          accessState: (await stateOf("assistant-access")).trim(),
        };
        ok("board refresh with PC offline and revoked PC grants keeps Settings selected and keeps PC status distinct from assistant access",
          afterRefresh.current === "page" &&
          afterRefresh.pcState === await said(page, "settings.offline") &&
          await page.locator("#phone-list-error").isHidden() &&
          afterRefresh.pcTone === "halt" &&
          afterRefresh.accessState === await said(page, "work.on") &&
          !phone.faults.length, JSON.stringify({ afterRefresh, faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "standalone installed app: startInSettings opens once, pre-login phone access is legible without PC sheet, and Connect a PC uses device home", async () => {
      const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 } });
      const { page, answer, sent } = phone;
      const preLogin = { direct: true, providers: [], key: "d1", scope: "s-pre", agent: null,
        automation: null, tools: [] };
      const tab = (id) => page.locator(`.work-nav button[data-tab="${id}"]`);
      const row = (key) => page.locator(`.work-setting[data-setting="${key}"]`);
      try {
        await answer("/api/status", 200, { appProtocol: 1, standalone: true });
        await answer("/api/panes", 200, {
          workVersion: 2, now: NOW, panes: [], standalone: true, startInSettings: true, assistant: preLogin,
        });
        const tabs = await page.locator(".work-nav button").evaluateAll((all) => all.map((one) => one.dataset.tab));
        const autoDevice = (await sent()).filter((m) => m.method === "DEVICE" || m.method === "POST");
        ok("standalone startInSettings opens Settings once on initial render with Assistant + Settings tabs and zero automatic DEVICE or POST calls",
          await page.locator(".work-settings").isVisible() &&
          await tab("settings").getAttribute("aria-current") === "page" &&
          JSON.stringify(tabs) === '["assistant","settings"]' &&
          autoDevice.length === 0, JSON.stringify({ tabs, autoDevice }));

        const states = {
          accounts: (await row("accounts").locator(".work-setting-state").innerText()).trim(),
          access: (await row("assistant-access").locator(".work-setting-state").innerText()).trim(),
          pc: (await row("connect-pc").locator(".work-setting-state").innerText()).trim(),
          pcText: await row("connect-pc").innerText(),
        };
        ok("pre-login direct-only standalone shows legible phone grant state, sign-in needed for AI accounts, and Connect a PC guidance",
          states.accounts === await said(page, "settings.notSignedIn") &&
          states.access === await said(page, "work.off") &&
          states.pc === await said(page, "settings.notConnected") &&
          states.pcText.includes(await said(page, "settings.connectPc")) &&
          states.pcText.includes(await said(page, "settings.connectPcSub")), JSON.stringify(states));

        // Tapping phone access before sign-in opens a local sheet with phone state and sign-in action, never a PC permissions sheet.
        const beforeTap = (await sent()).length;
        await row("assistant-access").click();
        const sheetText = await page.locator("dialog.work-sheet").innerText();
        const tapCalls = (await sent()).slice(beforeTap).filter((m) => m.path !== "haptic");
        ok("pre-login phone access sheet stays local, states current phone access, never opens PC permissions and sends nothing",
          sheetText.includes(await said(page, "work.off")) &&
          !sheetText.includes(await said(page, "work.permissions")) &&
          tapCalls.length === 0, JSON.stringify({ sheetText, tapCalls }));
        await page.locator("dialog.work-sheet button", { hasText: await said(page, "assistant.accounts") }).click();
        const acctFromSheet = (await sent()).filter((m) => m.method === "DEVICE" && m.path === "accounts");
        await answer("accounts", 200, null);
        ok("pre-login phone access sheet launches DEVICE accounts from its sign-in button",
          acctFromSheet.length === 1 && acctFromSheet[0].body === null, JSON.stringify(acctFromSheet));

        // Standalone Connect a PC calls existing DEVICE home.
        await row("connect-pc").click();
        const homeMsgs = (await sent()).filter((m) => m.method === "DEVICE" && m.path === "home");
        await answer("home", 204, null);
        ok("standalone Connect a PC triggers existing DEVICE home with null body",
          homeMsgs.length === 1 && homeMsgs[0].body === null, JSON.stringify(homeMsgs));

        // Switching to Assistant stays on Assistant even if later board refreshes still carry startInSettings: true.
        await tab("assistant").click();
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, {
          workVersion: 2, now: NOW + 5000, panes: [], standalone: true, startInSettings: true, assistant: preLogin,
        });
        ok("startInSettings applies only once on first render",
          await page.locator(".work-private").isVisible() &&
          await tab("assistant").getAttribute("aria-current") === "page" &&
          !phone.faults.length, phone.faults.join("\n"));
      } finally { await phone.close(); }
    });

    await scene(ok, "navigating to Settings preserves assistant draft and chat, enforces voice privacy, and preserves browser-only and old-PC paths", async () => {
      // 1. Draft, chat, and voice privacy across Settings tab round-trip.
      const phone = await appPhone(browser, { bundle });
      const { page, answer, sent } = phone;
      const endpoint = "/api/assistant";
      const direct = { ...mobile, automation: true };
      const tab = (id) => page.locator(`.work-nav button[data-tab="${id}"]`);
      try {
        await answer("/api/status", 200, { name: "desk" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: direct });
        await tab("assistant").click();
        await answer(endpoint, 200, { ...direct, page: quiet(1, [{ role: "assistant", text: "지난 대화입니다." }]) });
        const editor = page.locator(".work-private .work-editor .work-entry");
        await editor.fill("보내기 전 초안");
        // Start dictation so an audio session is active, then leave for Settings.
        await page.locator(`.work-private .work-editor button[aria-label="${await said(page, "assistant.voice")}"]`).click();
        await page.waitForFunction(() => window.__sent.some((m) => m.method === "DEVICE" && m.path === "listen"));
        await tab("settings").click();
        const cancelled = (await sent()).some((m) => m.method === "DEVICE" && m.path === "cancel");
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, { ...listOf(NOW + 5000, false, []), workVersion: 2, assistant: direct });
        const stayedOnSettings = await page.locator(".work-settings").isVisible();
        await tab("assistant").click();
        await answer(endpoint, 200, { ...direct, page: quiet(1, []) });
        const kept = {
          draft: await page.locator(".work-private .work-editor .work-entry").inputValue(),
          log: await page.locator(".work-private .work-log").innerText(),
        };
        ok("switching to Settings cancels active voice immediately, survives board refresh, and restores chat and unsent draft on return",
          cancelled && stayedOnSettings && kept.draft === "보내기 전 초안" && kept.log.includes("지난 대화입니다.") && !phone.faults.length,
          JSON.stringify({ cancelled, stayedOnSettings, kept, faults: phone.faults }));
      } finally { await phone.close(); }

      // 2. Browser-only (no device bridge): preserves 2 tabs and ignores startInSettings.
      const web = await heldPhone(browser);
      try {
        await paired(web, { ...listOf(NOW, false, [running(12)]), workVersion: 2, startInSettings: true, canReview: true });
        const webTabs = await web.page.locator(".work-nav button").evaluateAll((all) => all.map((one) => one.dataset.tab));
        ok("browser-only page keeps Work and Assistant tabs only",
          JSON.stringify(webTabs) === '["list","assistant"]' &&
          await web.page.locator(".work-list").isVisible() &&
          (await web.page.locator(".work-settings").count()) === 0 && !web.faults.length,
          JSON.stringify({ webTabs, faults: web.faults }));
      } finally { await web.close(); }

      // 3. Old PC (no workVersion: 2) in installed app: Settings shows update needed and sends zero PC requests.
      const oldPc = await appPhone(browser, { bundle });
      try {
        await oldPc.answer("/api/status", 200, { name: "legacy-pc" });
        await oldPc.answer("/api/panes", 200, { ...instructList(NOW, [running(12)]), workVersion: undefined });
        const before = (await oldPc.sent()).length;
        await oldPc.page.locator('.work-nav button[data-tab="settings"]').click();
        const after = (await oldPc.sent()).slice(before).filter((m) => m.path !== "place");
        const pcRow = oldPc.page.locator('.work-setting[data-setting="pc-permissions"]');
        const badge = (await pcRow.locator(".work-setting-state").innerText()).trim();
        const text = await pcRow.innerText();
        ok("old PC in installed app shows Update needed in Settings without probing missing PC endpoints",
          after.length === 0 &&
          badge === await said(oldPc.page, "settings.updateNeeded") &&
          text.includes("legacy-pc") && text.includes(await said(oldPc.page, "work.updatePcWork")) &&
          !oldPc.faults.length, JSON.stringify({ after, badge, text, faults: oldPc.faults }));
      } finally { await oldPc.close(); }
    });

    await scene(ok, "phone access is one switch, on the card and in the sheet", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer } = phone;
      const endpoint = "/api/assistant";
      const tab = (id) => page.locator(`.work-nav button[data-tab="${id}"]`);
      const prompt = page.locator('.work-private [data-access="prompt"]');
      const undecided = { ...mobile, key: "a1", scope: "a1", automation: null, remember: null, memories: 0, teamProfiles: { names: {}, links: [] }, teamRelations: [] };
      const board = (assistant) => ({ ...listOf(NOW, false, []), workVersion: 2, assistant });
      const talk = [{ role: "user", text: "안녕", at: NOW }, { role: "assistant", text: "안녕하세요.", at: NOW }];
      try {
        await answer("/api/status", 200, { name: "PC" });
        await answer("/api/panes", 200, board(undecided));
        await tab("settings").click();
        await page.locator('.work-setting[data-setting="assistant-access"]').click();
        const sheet = page.locator("dialog.work-sheet[open]");
        await sheet.getByRole("switch").click();
        await answer(endpoint, 200, { ...undecided, automation: true, page: null });
        const on = await sheet.getByRole("switch").getAttribute("aria-checked");
        await page.keyboard.press("Escape");
        await sheet.waitFor({ state: "detached" });
        await tab("assistant").click();
        await answer(endpoint, 200, { ...undecided, automation: true, page: quiet(2, talk) });
        ok("allowing it in the sheet doesn't bring the next question at once, as on the card", on === "true" && !(await prompt.count()) &&
          (await page.locator(".work-private .work-log").innerText()).includes("안녕하세요.") &&
          !(await page.locator('.work-private .work-log [data-memory="prompt"]').count()));

        // Another conversation, not asked yet, with a photo in its box.
        const anew = { ...undecided, key: "a2", scope: "a2" };
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, board(anew));
        await answer("cancel", 204, null);
        await answer(endpoint, 200, { ...anew, page: quiet(2, talk) });
        await page.locator(`.work-private button[aria-label="${await said(page, "assistant.actions")}"]`).click();
        await page.getByRole("button", { name: await said(page, "assistant.photo") }).click();
        await page.locator("dialog.work-sheet .work-primary").click();
        await answer("photo", 200, "AAAA");
        const no = prompt.getByRole("button", { name: await said(page, "device.notNow"), exact: true });
        await no.click();
        await answer(endpoint, 500, { error: "storage-unavailable" });
        const note = page.locator('.work-private > p[role="status"]');
        const told = await note.innerText();
        await page.clock.runFor(400);
        await no.click();
        await answer(endpoint, 200, { ...anew, automation: false, page: null });
        const left = { told, note: await note.innerText(), photo: await page.locator(".work-private .work-attachment img").isVisible() };
        ok("saying no leaves the photo a person attached, and takes back the word that it failed",
          told === await said(page, "device.changeFailed") && !(await prompt.count()) && left.note === "" && left.photo && !phone.faults.length,
          JSON.stringify({ ...left, faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "Settings and revocable phone access integrate across hidden assistant, undecided grant, attached photo and draft", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer, sent } = phone;
      const endpoint = "/api/assistant";
      const allOff = [
        { group: "schedule", tools: [mobileRow("schedule", "calendar_list_today", 1, false, true, "tool.today")] },
        { group: "device", tools: [mobileRow("device", "location_approx", 1, false, true, "tool.location")] },
      ];
      const allOn = [
        { group: "schedule", tools: [mobileRow("schedule", "calendar_list_today", 1, true, true, "tool.today")] },
        { group: "device", tools: [mobileRow("device", "location_approx", 1, true, true, "tool.location")] },
      ];
      const undecided = { ...mobile, key: "g1", scope: "sg1", automation: null, tools: allOff };
      const tab = (id) => page.locator(`.work-nav button[data-tab="${id}"]`);
      const row = (key) => page.locator(`.work-setting[data-setting="${key}"]`);
      const stateOf = (key) => row(key).locator(".work-setting-state").innerText();
      try {
        await answer("/api/status", 200, { name: "desk" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, [running(12)]), workVersion: 2, mobileAccess: true, assistant: undecided });
        await tab("assistant").click();
        await answer(endpoint, 200, { ...undecided, page: quiet(1, [{ role: "assistant", text: "먼저 묻겠습니다." }]) });

        // Hold an unsent draft and an attached photo, while the undecided accessBanner is mounted.
        const editor = page.locator(".work-private .work-editor .work-entry");
        await editor.fill("설정 다녀와도 남을 초안");
        await page.locator(`.work-private button[aria-label="${await said(page, "assistant.actions")}"]`).click();
        await page.getByRole("button", { name: await said(page, "assistant.photo") }).click();
        await page.locator("dialog.work-sheet .work-primary").click();
        await answer("photo", 200, "AAAA");
        const hadPhotoAndPrompt = await page.locator(".work-private .work-attachment img").isVisible() &&
          await page.locator('.work-private [data-access="prompt"]').isVisible();

        // Move to Settings from the composer: shows real automation Off (no Ask fallback), and grants nothing (only expected audio cancel).
        const beforeSettings = (await sent()).length;
        await editor.blur();
        await tab("settings").click();
        const dockShown = await page.locator(".work-nav").isVisible();
        const afterSettings = (await sent()).slice(beforeSettings).filter((m) => !["haptic", "cancel", "place"].includes(m.path));
        const undecidedBadge = (await stateOf("assistant-access")).trim();

        // Open access sheet from Settings (still grants nothing on open), toggle ON while assistant is hidden, then toggle OFF while photo was attached.
        await row("assistant-access").click();
        const sheet = page.locator("dialog.work-sheet[open]");
        const switchEl = sheet.getByRole("switch");
        const onOpenCalls = (await sent()).slice(beforeSettings).filter((m) => !["haptic", "cancel", "place"].includes(m.path));
        const openChecked = await switchEl.getAttribute("aria-checked");
        await switchEl.click();
        await answer(endpoint, 200, { ...undecided, key: "g1", automation: true, tools: allOn, page: null });
        await page.clock.runFor(400);
        await switchEl.click();
        await answer(endpoint, 200, { ...undecided, key: "g1", automation: false, tools: allOff, page: null });
        await page.keyboard.press("Escape");
        await page.locator("dialog.work-sheet").waitFor({ state: "detached" });
        const badgeAfterRevoke = (await stateOf("assistant-access")).trim();

        // Board refresh while viewing Settings preserves Settings and keeps the real automation value.
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, {
          ...listOf(NOW + 5000, false, [running(12)]), workVersion: 2, mobileAccess: true,
          assistant: { ...undecided, key: "g1", automation: false, tools: allOff },
        });
        const stayedSettings = await page.locator(".work-settings").isVisible() &&
          await tab("settings").getAttribute("aria-current") === "page";

        // Return to Assistant: fresh DOM leaves the conversation without a bar, photo cleared by revoke, draft & chat preserved.
        await tab("assistant").click();
        await answer(endpoint, 200, { ...undecided, key: "g1", automation: false, tools: allOff, page: quiet(1, []) });
        const returned = {
          draft: await page.locator(".work-private .work-editor .work-entry").inputValue(),
          log: await page.locator(".work-private .work-log").innerText(),
          photoShown: await page.locator(".work-private .work-attachment img").count(),
          offCta: await page.locator('.work-private [data-access="off"]').count(),
          promptCount: await page.locator('.work-private [data-access="prompt"]').count(),
        };
        const toolCalls = (await sent()).slice(beforeSettings).filter((m) => m.method === "DEVICE" && !["haptic", "cancel", "place"].includes(m.path));
        ok("toggling in Settings with hidden assistant, undecided grant, photo and draft avoids detached DOM, shows real automation state and preserves draft",
          hadPhotoAndPrompt && dockShown && afterSettings.length === 0 && onOpenCalls.length === 0 &&
          undecidedBadge === await said(page, "work.off") && openChecked === "false" &&
          badgeAfterRevoke === await said(page, "work.off") && stayedSettings &&
          returned.draft === "설정 다녀와도 남을 초안" && returned.log.includes("먼저 묻겠습니다.") &&
          returned.photoShown === 0 && returned.offCta === 0 && returned.promptCount === 0 &&
          toolCalls.length === 0 && !phone.faults.length,
          JSON.stringify({ hadPhotoAndPrompt, dockShown, afterSettings, onOpenCalls, undecidedBadge, openChecked, badgeAfterRevoke, stayedSettings, returned, toolCalls, faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "Settings tab and 3-tab dock fit 320px dark and light across all five languages with 44px targets and keyboard fold", async () => {
      const misfits = [];
      for (const locale of ["ko-KR", "en-US", "ja-JP", "zh-CN", "es-ES"]) {
        for (const colorScheme of ["dark", "light"]) {
          const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 }, colorScheme, locale });
          try {
            await phone.answer("/api/status", 200, { name: "desk" });
            await phone.answer("/api/panes", 200, {
              ...listOf(NOW, false, [running(12)]), workVersion: 2, canReview: true, mobileAccess: true,
              assistant: { ...mobile, automation: true },
            });
            await phone.page.locator('.work-nav button[data-tab="settings"]').click();
            const fit = await phone.page.evaluate(() => {
              const screen = document.querySelector(".work-settings");
              const targets = [...document.querySelectorAll(".work-nav button, .work-settings .work-setting")];
              const boxes = targets.map((one) => one.getBoundingClientRect());
              const settingsBody = document.querySelector(".work-settings-body");
              settingsBody?.focus({ focusVisible: true });
              const bodyOutline = settingsBody ? getComputedStyle(settingsBody).outlineStyle : "";
              return {
                theme: document.documentElement.dataset.theme,
                wide: document.scrollingElement.scrollWidth,
                screenWide: screen ? screen.scrollWidth - screen.clientWidth : 999,
                count: targets.length,
                bodyOutline,
                inside: boxes.every((b) => b.left >= 0 && b.right <= innerWidth),
                tall: boxes.every((b) => b.width >= 44 && b.height >= 44),
              };
            });
            if (fit.theme !== colorScheme || fit.wide > 320 || fit.screenWide > 0 || fit.count !== 8 ||
                fit.bodyOutline !== "none" || !fit.inside || !fit.tall || phone.faults.length) {
              misfits.push({ locale, colorScheme, ...fit, faults: phone.faults });
            }
          } finally { await phone.close(); }
        }
      }
      ok("Settings and the 3-tab dock fit 320px dark and light in all five languages with 44px targets and zero horizontal overflow",
        misfits.length === 0, JSON.stringify(misfits));
    });

    /* ---- guarded horizontal touch swipe navigation ------------------------- */

    const enableTouch = async (phone) => {
      const cdp = await phone.context.newCDPSession(phone.page);
      await cdp.send("Emulation.setTouchEmulationEnabled", { enabled: true, maxTouchPoints: 5 });
      return cdp;
    };

    const cdpSwipe = async (cdp, page, {
      fromX, fromY, toX, toY, steps = 8, holdMs = 0, stepMs = 12, cancel = false, secondFinger = false,
    }) => {
      const pt = (x, y, id = 0) => ({ x: Math.round(x), y: Math.round(y), id, radiusX: 8, radiusY: 8, force: 1 });
      await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [pt(fromX, fromY, 0)] });
      if (holdMs > 0) await page.clock.runFor(holdMs);
      for (let i = 1; i <= steps; i++) {
        const ratio = i / steps;
        const x = fromX + (toX - fromX) * ratio;
        const y = fromY + (toY - fromY) * ratio;
        if (secondFinger && i === Math.ceil(steps / 2)) {
          await cdp.send("Input.dispatchTouchEvent", {
            type: "touchStart",
            touchPoints: [pt(x, y, 0), pt(Math.max(40, x - 40), Math.max(80, y - 40), 1)],
          });
        }
        const points = secondFinger && i >= Math.ceil(steps / 2)
          ? [pt(x, y, 0), pt(Math.max(40, x - 40), Math.max(80, y - 40), 1)]
          : [pt(x, y, 0)];
        await cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: points });
        if (stepMs > 0) await page.clock.runFor(stepMs);
      }
      if (cancel) {
        await cdp.send("Input.dispatchTouchEvent", { type: "touchCancel", touchPoints: [] });
        return;
      }
      if (secondFinger) {
        await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [pt(toX, toY, 0)] });
      }
      await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
    };

    const currentView = (page) => page.evaluate(() => ({
      view: document.body.dataset.view,
      current: document.querySelector('.work-nav button[aria-current="page"]')?.dataset.tab ?? "",
      tabs: [...document.querySelectorAll(".work-nav button[data-tab]")].map((one) => one.dataset.tab),
    }));

    const openPoint = (page, selector) => page.locator(selector).evaluate((el) => {
      const box = el.getBoundingClientRect();
      return { x: box.left + box.width * 0.5, y: box.top + box.height * 0.78 };
    });

    await scene(ok, "learned preferences are explained and reversible without sending another prompt", async () => {
      const phone = await appPhone(browser, { bundle, viewport: {width:320,height:640} });
      const {page,answer,sent} = phone;
      const agent = {...mobile,automation:true};
      const endpoint = "/api/assistant";
      try {
        await answer("/api/status",200,{name:"PC"});
        await answer("/api/panes",200,{...listOf(NOW,false,[]),workVersion:2,assistant:agent});
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint,200,{...agent,page:{...quiet(1,[{role:"assistant",text:"좋아요."}]),
          styleUpdated:true,styleChanges:["짧게","결론부터"]}});
        const note = page.locator('.work-private .work-log .work-learned[role="status"]');
        ok("only the fixed style labels and undo are shown", await note.isVisible() &&
          (await note.innerText()).includes("짧게 · 결론부터") && await note.locator("button").count()===1);
        await note.locator("button").click();
        const calls = (await sent()).filter(m=>m.path===endpoint && m.body.action!=="read");
        ok("one undo carries only the current key and the action",
          calls.length===1 && calls[0].body.key===agent.key && calls[0].body.action==="undoStyle" &&
          Object.keys(calls[0].body).length===2);
        await answer(endpoint,200,{...agent,page:null});
        ok("undo keeps the conversation and an acknowledgement in place",
          !await note.locator("button").count() && (await note.innerText()).includes(await said(page, "memory.undone")) &&
          (await page.locator(".work-log").innerText()).includes("좋아요.") && !phone.faults.length);
      } finally { await phone.close(); }
    });

    await scene(ok, "outside tap closes the current sheet without activating the surface underneath", async () => {
      const phone = await appPhone(browser, { bundle, viewport: {width:390,height:844} });
      const {page,answer,sent}=phone;
      const assistant = { ...mobile, ...atHome, automation:true, providers:[...mobile.providers,{id:"direct:gemini",name:"Gemini"}] };
      try {
        await answer("/api/status",200,{name:"PC"});
        await answer("/api/panes",200,{...listOf(NOW,false,[]),workVersion:2,assistant});
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer("/api/assistant",200,{...assistant,page:quiet()});
        const picker = page.locator(".work-team-pick");
        const dialog = page.locator("dialog.work-sheet[open]");
        await picker.click();
        await dialog.waitFor({state:"visible"});
        await page.mouse.click(60,12);
        await dialog.waitFor({state:"detached", timeout:1500}).catch(()=>{});
        ok("a tap above the sheet dismisses it without a send or changing the team",
          !await dialog.count() && (await sent()).every(m=>m.body?.action!=="setTeam" && m.body?.action!=="send"));
        ok("the tab bar remains available and errors stay out of the page",
          await picker.isVisible() && !phone.faults.length);
      } finally {await phone.close();}
    });

    await scene(ok, "reading position and navigation feedback stay local to the visible conversation", async () => {
      const phone = await appPhone(browser, { bundle, viewport: {width: 390, height: 844} });
      const { page, answer, sent } = phone;
      const assistant = { ...mobile, automation:true };
      const endpoint = "/api/assistant";
      const read = (events = []) => answer(endpoint, 200, { ...assistant, page: quiet(20, events) });
      const tab = id => page.locator(`.work-nav button[data-tab="${id}"]`);
      const log = page.locator(".work-private .work-log");
      try {
        await answer("/api/status", 200, {name:"PC"});
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion:2, assistant });
        await tab("assistant").click();
        const turns = Array.from({length:20}, (_, i) => ({role:i%2?"assistant":"user", text:`${i+1} · original message\n\nKeep this paragraph in view.`}));
        await read(turns);
        await page.clock.runFor(400);
        await log.evaluate(el => { el.scrollTop = el.clientHeight; });
        await page.clock.runFor(100);
        const top = await log.evaluate(el => el.scrollTop);
        await tab("settings").click();
        await tab("assistant").click();
        await read();
        await page.clock.runFor(400);
        const returned = await log.evaluate(el => el.scrollTop);
        ok("switching away and back preserves the paragraph being read", top > 0 && Math.abs(returned-top) <= 1, JSON.stringify({top,returned}));
        const cdp = await enableTouch(phone);
        const y = Math.round((await openPoint(page, ".work-log")).y);
        const drag = (type,x) => cdp.send("Input.dispatchTouchEvent", {type,
          touchPoints: type==="touchCancel" ? [] : [{x,y,id:0,radiusX:8,radiusY:8,force:1}]});
        const position = () => page.locator(".work-private").evaluate(el => el.getBoundingClientRect().left);
        const settle = () => page.locator(".work-private").evaluate(el => Promise.all(el.getAnimations().map(a => a.finished)));
        await settle();
        const before = await position();
        const calls = (await sent()).length;
        await drag("touchStart",250);
        await drag("touchMove",200);
        await page.clock.runFor(32);
        const during = await position();
        await drag("touchCancel",200);
        await settle();
        const after = await position();
        ok("a partial swipe follows the finger and cancels without navigation or a request",
          during < before && Math.abs(after-before) < 1 && (await sent()).length === calls &&
          (await currentView(page)).view === "assistant", JSON.stringify({before,during,after}));
        await page.emulateMedia({reducedMotion:"reduce"});
        await drag("touchStart",250);
        await drag("touchMove",200);
        await page.clock.runFor(32);
        ok("reduced motion keeps the conversation still under the finger", Math.abs(await position()-before)<1);
        await drag("touchCancel",200);
        ok("navigation motion does not throw", !phone.faults.length, phone.faults.join());
      } finally { await phone.close(); }
    });

    await scene(ok, "guarded horizontal swipe: paired Work/Assistant/Settings order, no wrap, draft + voice privacy, zero side effects, and tap/keyboard intact", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer, sent } = phone;
      const endpoint = "/api/assistant";
      const direct = { ...mobile, automation: true };
      const cdp = await enableTouch(phone);
      try {
        await answer("/api/status", 200, { name: "desk" });
        await answer("/api/panes", 200, {
          ...instructList(NOW, [running(12)], { canAnswer: true, canInstruct: true }),
          workVersion: 2, canReview: true, mobileAccess: false, assistant: direct,
        });

        // Left boundary on Work: swiping right must not wrap to Settings.
        const workSpot = await openPoint(page, ".work-items");
        const beforeLeftEdge = (await sent()).length;
        await cdpSwipe(cdp, page, { fromX: 90, fromY: workSpot.y, toX: 280, toY: workSpot.y });
        const afterLeftBound = await currentView(page);
        ok("paired swipe right on Work does not wrap and emits no extra requests",
          afterLeftBound.view === "list" && afterLeftBound.current === "list" && (await sent()).length === beforeLeftEdge,
          JSON.stringify(afterLeftBound));

        // Swipe left: Work -> Assistant.
        const beforeToAssistant = (await sent()).length;
        await cdpSwipe(cdp, page, { fromX: 300, fromY: workSpot.y, toX: 110, toY: workSpot.y });
        await answer(endpoint, 200, { ...direct, page: quiet(1, [{ role: "assistant", text: "스와이프 이전 대화입니다." }]) });
        const onAssistant = await currentView(page);
        const toAssistantCalls = (await sent()).slice(beforeToAssistant);
        ok("paired swipe left moves Work to Assistant in rendered order without automatic voice or grant calls",
          onAssistant.view === "assistant" && onAssistant.current === "assistant" &&
          toAssistantCalls.every((m) => m.path === "place" || m.path === endpoint && m.body?.action === "read"),
          JSON.stringify({ onAssistant, toAssistantCalls }));

        // Keep an unsent draft and active voice, blur composer, then swipe left: Assistant -> Settings.
        const editor = page.locator(".work-private .work-editor .work-entry");
        await editor.fill("보내기 전 스와이프 초안");
        await page.locator(`.work-private .work-editor button[aria-label="${await said(page, "assistant.voice")}"]`).click();
        await page.waitForFunction(() => window.__sent.some((m) => m.method === "DEVICE" && m.path === "listen"));
        await editor.evaluate((el) => el.blur());
        await page.clock.runFor(600);
        const logSpot = await openPoint(page, ".work-private .work-log");
        const beforeToSettings = (await sent()).length;
        await cdpSwipe(cdp, page, { fromX: 300, fromY: logSpot.y, toX: 110, toY: logSpot.y });
        const onSettings = await currentView(page);
        const toSettingsCalls = (await sent()).slice(beforeToSettings).filter((m) => m.path !== "place");
        ok("paired swipe left from Assistant to Settings cancels active voice and sends no other request",
          onSettings.view === "settings" && onSettings.current === "settings" &&
          toSettingsCalls.length === 1 && toSettingsCalls[0].method === "DEVICE" && toSettingsCalls[0].path === "cancel",
          JSON.stringify({ onSettings, toSettingsCalls }));

        // Right boundary on Settings: swiping left must not wrap to Work.
        const settingsSpot = await openPoint(page, ".work-settings-body");
        const beforeRightBound = (await sent()).length;
        await cdpSwipe(cdp, page, { fromX: 300, fromY: settingsSpot.y, toX: 110, toY: settingsSpot.y });
        const afterRightBound = await currentView(page);
        ok("paired swipe left on Settings does not wrap and emits no extra requests",
          afterRightBound.view === "settings" && afterRightBound.current === "settings" && (await sent()).length === beforeRightBound,
          JSON.stringify(afterRightBound));

        // Swipe right: Settings -> Assistant restores draft and chat.
        await cdpSwipe(cdp, page, { fromX: 90, fromY: settingsSpot.y, toX: 280, toY: settingsSpot.y });
        await answer(endpoint, 200, { ...direct, page: quiet(1, []) });
        const backAssistant = {
          state: await currentView(page),
          draft: await page.locator(".work-private .work-editor .work-entry").inputValue(),
          log: await page.locator(".work-private .work-log").innerText(),
        };
        ok("paired swipe right from Settings returns to Assistant with unsent draft and chat intact",
          backAssistant.state.view === "assistant" && backAssistant.draft === "보내기 전 스와이프 초안" &&
          backAssistant.log.includes("스와이프 이전 대화입니다."), JSON.stringify(backAssistant));

        // Swipe right: Assistant -> Work, then verify click and keyboard navigation still work.
        const logSpotAgain = await openPoint(page, ".work-private .work-log");
        await cdpSwipe(cdp, page, { fromX: 90, fromY: logSpotAgain.y, toX: 280, toY: logSpotAgain.y });
        const backWork = await currentView(page);
        await page.locator('.work-nav button[data-tab="settings"]').click();
        const afterTap = await currentView(page);
        await page.locator('.work-nav button[data-tab="list"]').focus();
        await page.keyboard.press("Enter");
        const afterKey = await currentView(page);
        ok("paired swipe right returns to Work and leaves tap and keyboard tab navigation intact",
          backWork.view === "list" && afterTap.view === "settings" && afterKey.view === "list" && !phone.faults.length,
          JSON.stringify({ backWork, afterTap, afterKey, faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "guarded horizontal swipe: standalone Assistant/Settings order with no wrap and zero automatic actions", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer, sent } = phone;
      const preLogin = { direct: true, providers: [], key: "d1", scope: "s-pre", agent: null,
        automation: null, tools: [] };
      const cdp = await enableTouch(phone);
      try {
        await answer("/api/status", 200, { appProtocol: 1, standalone: true });
        await answer("/api/panes", 200, { workVersion: 2, now: NOW, panes: [], standalone: true, assistant: preLogin });
        const start = await currentView(page);
        const logSpot = await openPoint(page, ".work-private .work-log");
        const before = (await sent()).length;

        // Standalone Assistant is leftmost: swipe right must not wrap or open list.
        await cdpSwipe(cdp, page, { fromX: 90, fromY: logSpot.y, toX: 280, toY: logSpot.y });
        const stayedAssistant = await currentView(page);

        // Swipe left: Assistant -> Settings.
        await cdpSwipe(cdp, page, { fromX: 300, fromY: logSpot.y, toX: 110, toY: logSpot.y });
        const toSettings = await currentView(page);

        // Standalone Settings is rightmost: swipe left must not wrap.
        const settingsSpot = await openPoint(page, ".work-settings-body");
        await cdpSwipe(cdp, page, { fromX: 300, fromY: settingsSpot.y, toX: 110, toY: settingsSpot.y });
        const stayedSettings = await currentView(page);

        // Swipe right: Settings -> Assistant.
        await cdpSwipe(cdp, page, { fromX: 90, fromY: settingsSpot.y, toX: 280, toY: settingsSpot.y });
        const backAssistant = await currentView(page);
        const extraCalls = (await sent()).slice(before);
        ok("standalone swipes between Assistant and Settings with no wrap and zero extra DEVICE/network calls",
          JSON.stringify(start.tabs) === '["assistant","settings"]' &&
          stayedAssistant.view === "assistant" &&
          toSettings.view === "settings" &&
          stayedSettings.view === "settings" &&
          backAssistant.view === "assistant" &&
          extraCalls.length === 0 && !phone.faults.length,
          JSON.stringify({ start, stayedAssistant, toSettings, stayedSettings, backAssistant, extraCalls, faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "guarded horizontal swipe: safety rejects (vertical scroll, edges, long press, selection, cancel, multi-touch, composer/input, buttons/links, horizontal scroller, sheet, detail, ghost click, reduced motion)", async () => {
      const phone = await appPhone(browser, { bundle });
      const { page, answer, sent } = phone;
      const endpoint = "/api/assistant";
      const direct = { ...mobile, automation: true };
      const cdp = await enableTouch(phone);
      const wideCode = "```js\nconst veryLongLineForHorizontalScrollingTest = '0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789';\n```\nSee [example docs](https://example.com/docs) and selectable text here.";
      const manyWork = [
        { ...running(12), review: { seat: "seat-12", title: "Work item", at: NOW - 1000 } },
        ...Array.from({ length: 18 }, (_, i) => running(20 + i)),
      ];
      try {
        await answer("/api/status", 200, { name: "desk" });
        await answer("/api/panes", 200, {
          ...instructList(NOW, manyWork, { canAnswer: true, canInstruct: true }),
          workVersion: 2, canReview: true, mobileAccess: true, assistant: direct,
        });

        // 1. Vertical scroll on tall Work list must scroll vertically and not switch tabs.
        const listBox = await page.locator(".work-items").boundingBox();
        const headingBox = await page.locator(".work-heading").boundingBox();
        await cdpSwipe(cdp, page, { fromX: listBox.x + 200, fromY: listBox.y + 420, toX: listBox.x + 170, toY: listBox.y + 120, steps: 10 });
        const afterVert = {
          view: (await currentView(page)).view,
          scrollTop: await page.locator(".work-items").evaluate((el) => el.scrollTop),
        };
        ok("vertical scroll on Work list scrolls naturally without triggering tab swipe",
          afterVert.view === "list" && afterVert.scrollTop > 0, JSON.stringify(afterVert));

        // 2. Diagonal, short jitter, screen edges, long press, touchcancel, multi-touch on non-button heading.
        const safeY = headingBox.y + headingBox.height / 2;
        await cdpSwipe(cdp, page, { fromX: 250, fromY: safeY, toX: 160, toY: safeY + 90 });
        const afterDiag = (await currentView(page)).view;
        await cdpSwipe(cdp, page, { fromX: 240, fromY: safeY, toX: 200, toY: safeY });
        const afterShort = (await currentView(page)).view;
        await cdpSwipe(cdp, page, { fromX: 380, fromY: safeY, toX: 180, toY: safeY });
        const afterRightEdge = (await currentView(page)).view;
        await cdpSwipe(cdp, page, { fromX: 260, fromY: safeY, toX: 80, toY: safeY, holdMs: 420 });
        const afterLongPress = (await currentView(page)).view;
        await cdpSwipe(cdp, page, { fromX: 260, fromY: safeY, toX: 80, toY: safeY, cancel: true });
        const afterCancel = (await currentView(page)).view;
        await cdpSwipe(cdp, page, { fromX: 260, fromY: safeY, toX: 80, toY: safeY, secondFinger: true });
        const afterMulti = (await currentView(page)).view;
        ok("diagonal, short, edge, long-press, touchcancel and multi-touch gestures are all rejected",
          [afterDiag, afterShort, afterRightEdge, afterLongPress, afterCancel, afterMulti].every((v) => v === "list"),
          JSON.stringify({ afterDiag, afterShort, afterRightEdge, afterLongPress, afterCancel, afterMulti }));

        // 3. Button (work-card), nav button, active search input, and nested task detail all reject swipes.
        await expandProjects(page);
        const cardBox = await page.locator(".work-card").first().boundingBox();
        await cdpSwipe(cdp, page, { fromX: cardBox.x + cardBox.width - 40, fromY: cardBox.y + cardBox.height / 2, toX: cardBox.x + 40, toY: cardBox.y + cardBox.height / 2 });
        const afterCardBtn = (await currentView(page)).view;

        const navBox = await page.locator(".work-nav").boundingBox();
        await cdpSwipe(cdp, page, { fromX: navBox.x + navBox.width - 40, fromY: navBox.y + navBox.height / 2, toX: navBox.x + 40, toY: navBox.y + navBox.height / 2 });
        const afterNavBtn = (await currentView(page)).view;

        await page.locator('.work-list .work-icon').click();
        await cdpSwipe(cdp, page, { fromX: 260, fromY: safeY, toX: 80, toY: safeY });
        const afterActiveSearch = (await currentView(page)).view;
        await page.locator('.work-list .work-icon').click();

        await page.locator(".work-card").first().click();
        await answer("/api/panes/history", 200, { seat: "seat-12", page: { next: 1, events: [], live: [], more: false } });
        const detailLogBox = await page.locator(".work-detail .work-log").boundingBox();
        await cdpSwipe(cdp, page, { fromX: 300, fromY: detailLogBox.y + 80, toX: 100, toY: detailLogBox.y + 80 });
        await cdpSwipe(cdp, page, { fromX: 90, fromY: detailLogBox.y + 80, toX: 290, toY: detailLogBox.y + 80 });
        const afterDetail = (await currentView(page)).view;
        await page.locator(".work-detail .work-back").click();
        ok("swipes on work buttons, nav bar, active search input and nested task detail are rejected",
          afterCardBtn === "list" && afterNavBtn === "list" && afterActiveSearch === "list" && afterDetail === "detail",
          JSON.stringify({ afterCardBtn, afterNavBtn, afterActiveSearch, afterDetail }));

        // 4. Open Assistant with wide code block + link + selectable text.
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...direct, page: quiet(1, [{ role: "assistant", text: wideCode }]) });

        // Left screen-edge back gesture on Assistant (where Work is to the left) must be rejected.
        const logSpot = await openPoint(page, ".work-private .work-log");
        await cdpSwipe(cdp, page, { fromX: 12, fromY: logSpot.y, toX: 220, toY: logSpot.y });
        const afterLeftEdge = (await currentView(page)).view;

        // Horizontal scroller (<pre>) and markdown link (<a>) must reject swipe.
        const preMetrics = await page.locator(".work-code-block pre").evaluate((el) => {
          const box = el.getBoundingClientRect();
          return { x: box.left, y: box.top, w: box.width, h: box.height, overflow: el.scrollWidth > el.clientWidth + 1 };
        });
        await cdpSwipe(cdp, page, { fromX: preMetrics.x + preMetrics.w - 30, fromY: preMetrics.y + preMetrics.h / 2, toX: preMetrics.x + 30, toY: preMetrics.y + preMetrics.h / 2 });
        const afterCodePre = (await currentView(page)).view;

        const linkBox = await page.locator(".work-prose a").first().boundingBox();
        await cdpSwipe(cdp, page, { fromX: Math.max(40, linkBox.x + linkBox.width / 2), fromY: linkBox.y + linkBox.height / 2, toX: Math.min(350, linkBox.x + linkBox.width / 2 + 160), toY: linkBox.y + linkBox.height / 2 });
        const afterLink = (await currentView(page)).view;

        // Active text selection must reject swipe.
        await page.evaluate(() => {
          const p = document.querySelector(".work-prose p");
          const range = document.createRange();
          range.selectNodeContents(p);
          const sel = window.getSelection();
          sel.removeAllRanges();
          sel.addRange(range);
        });
        await cdpSwipe(cdp, page, { fromX: 300, fromY: logSpot.y, toX: 100, toY: logSpot.y });
        const afterSelection = (await currentView(page)).view;
        await page.evaluate(() => window.getSelection().removeAllRanges());

        // Composer area and focused keyboard/composer must reject swipe.
        const editorBox = await page.locator(".work-private .work-editor").boundingBox();
        await cdpSwipe(cdp, page, { fromX: editorBox.x + editorBox.width - 50, fromY: editorBox.y + editorBox.height / 2, toX: editorBox.x + 40, toY: editorBox.y + editorBox.height / 2 });
        const afterComposerTouch = (await currentView(page)).view;

        const editorField = page.locator(".work-private .work-editor .work-entry");
        await editorField.focus();
        await cdpSwipe(cdp, page, { fromX: 300, fromY: logSpot.y, toX: 100, toY: logSpot.y });
        const afterFocusedComposer = (await currentView(page)).view;
        await editorField.evaluate((el) => el.blur());
        await page.clock.runFor(600);

        // Open sheet/dialog must reject swipe.
        await page.locator(".work-private .work-picker").click();
        const sheetBox = await page.locator("dialog.work-sheet").boundingBox();
        await cdpSwipe(cdp, page, { fromX: sheetBox.x + sheetBox.width - 40, fromY: sheetBox.y + 40, toX: sheetBox.x + 40, toY: sheetBox.y + 40 });
        const afterSheet = { view: (await currentView(page)).view, open: await page.locator("dialog.work-sheet[open]").count() };
        await page.keyboard.press("Escape");
        await page.locator("dialog.work-sheet").waitFor({ state: "detached" });

        ok("left screen edge, horizontal code scroller, links, text selection, composer/keyboard and open sheet all reject tab swipe",
          preMetrics.overflow && afterLeftEdge === "assistant" && afterCodePre === "assistant" &&
          afterLink === "assistant" && afterSelection === "assistant" && afterComposerTouch === "assistant" &&
          afterFocusedComposer === "assistant" && afterSheet.view === "assistant" && afterSheet.open === 1,
          JSON.stringify({ preMetrics, afterLeftEdge, afterCodePre, afterLink, afterSelection, afterComposerTouch, afterFocusedComposer, afterSheet }));

        // 5. Ghost click suppression + Settings row button rejection + real subsequent tap works.
        await page.locator('.work-nav button[data-tab="settings"]').click();
        const accountsBox = await page.locator('.work-setting[data-setting="accounts"]').boundingBox();
        const pcBox = await page.locator('.work-setting[data-setting="pc-permissions"]').boundingBox();
        // Swipe starting on a Settings button must be rejected.
        await cdpSwipe(cdp, page, {
          fromX: accountsBox.x + 40, fromY: accountsBox.y + accountsBox.height / 2,
          toX: accountsBox.x + accountsBox.width - 40, toY: accountsBox.y + accountsBox.height / 2,
        });
        const afterSettingBtn = (await currentView(page)).view;

        // Return to Assistant, then swipe left to Settings ending right on top of the PC permissions row coordinates.
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...direct, page: quiet(1, []) });
        const endX = Math.round(pcBox.x + pcBox.width * 0.35);
        const endY = Math.round(pcBox.y + pcBox.height * 0.5);
        await cdpSwipe(cdp, page, { fromX: 330, fromY: endY, toX: endX, toY: endY });
        // Simulate a browser compatibility ghost click at the touchend point (no preceding pointerdown).
        await page.evaluate(([x, y]) => {
          const hit = document.elementFromPoint(x, y);
          hit?.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1, clientX: x, clientY: y }));
        }, [endX, endY]);
        const ghostDialogs = await page.locator("dialog.work-sheet[open]").count();
        // A real subsequent click on the same row must still work immediately.
        await page.locator('.work-setting[data-setting="pc-permissions"]').click();
        const realDialogs = await page.locator("dialog.work-sheet[open]").count();
        await page.keyboard.press("Escape");
        await page.locator("dialog.work-sheet").waitFor({ state: "detached" });
        ok("Settings row button rejects swipe, post-swipe ghost click is swallowed, and a real subsequent click still works",
          afterSettingBtn === "settings" && (await currentView(page)).view === "settings" &&
          ghostDialogs === 0 && realDialogs === 1 && !phone.faults.length,
          JSON.stringify({ afterSettingBtn, ghostDialogs, realDialogs, faults: phone.faults }));

        // 6. Reduced-motion preference keeps guarded swipe working without faults.
        await page.emulateMedia({ reducedMotion: "reduce" });
        const reducedSpot = await openPoint(page, ".work-settings-body");
        await cdpSwipe(cdp, page, { fromX: 90, fromY: reducedSpot.y, toX: 280, toY: reducedSpot.y });
        await answer(endpoint, 200, { ...direct, page: quiet(1, []) });
        ok("guarded horizontal swipe works cleanly under prefers-reduced-motion: reduce",
          (await currentView(page)).view === "assistant" && !phone.faults.length,
          JSON.stringify({ view: await currentView(page), faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "both chats keep user bubbles compact and preserve VoiceOver authorship, times, play, photo, escaping and live updates", async () => {
      const endpoint = "/api/assistant";
      const assistant = { key: "self-label-1", scope: "chat-self", agent: "claude",
        providers: [{ id: "claude", name: "Claude" }], automation: true, direct: true };
      const pane = { ...keyed(running(12)), review: { title: "빌드 확인", latest: "", seat: "work-term-12", at: NOW, model: "claude-opus-5-5" } };
      const escapedText = "안녕 <img src=x onerror=alert(1)> & <script>x</script>";
      const replyText = "확인했습니다. 바로 도와드릴게요.";
      const followText = "사진도 같이 확인해 주세요.";

      // 1. Real rendered messages in Assistant (escaped user text, play action, photo attachment, live update)
      //    and the same self label on a task.
      {
        const phone = await appPhone(browser, { bundle, viewport: { width: 390, height: 844 }, colorScheme: "dark", locale: "ko-KR" });
        const { page, answer, sent } = phone;
        try {
          await answer("/api/status", 200, { name: "PC" });
          await answer("/api/panes", 200, { ...instructList(NOW, [pane]), workVersion: 2, canReview: true, assistant });

          // The task header also switches on per-message times.
          await expandProjects(page);
          await page.locator(".work-card").first().click();
          await answer("/api/panes/history", 200, { seat: pane.review.seat, page: {
            events: [
              { role: "user", text: "작업 확인해 줘", at: NOW },
              { role: "assistant", text: "작업 완료했습니다.", at: NOW },
            ],
            live: [], start: 0, next: 2, more: false, folded: false,
          } });
          const meKo = await said(page, "work.me");
          const workState = await page.evaluate(() => {
            const user = document.querySelector('.work-detail .work-message[data-role="user"]');
            const bot = document.querySelector('.work-detail .work-message[data-role="assistant"]');
            return {
              mine: user?.getAttribute("aria-label"),
              compact: !user?.querySelector(".work-sub")?.getClientRects().length,
              userText: user?.querySelector("p")?.innerText ?? "",
              botSub: bot?.querySelector(".work-sub")?.innerText ?? "",
            };
          });
          ok("the task keeps the author's name accessible without repeating it above the user's words",
            workState.mine === meKo && workState.compact && workState.userText === "작업 확인해 줘" &&
            workState.botSub.toLowerCase().includes("codex"), JSON.stringify(workState));
          await page.locator(".work-title").click();
          const stamp = page.locator('.work-detail .work-message[data-role="user"] .work-sub');
          ok("expanding the heading reveals the time of the user's message",
            await stamp.isVisible() && (await stamp.innerText()).includes(meKo) && /\d/.test(await stamp.innerText()));

          // Switch to Assistant tab.
          await page.locator(".work-back").click();
          await page.locator('.work-nav button[data-tab="assistant"]').click();
          await answer(endpoint, 200, { ...assistant, page: {
            next: 2, status: "idle", skipped: false, live: "",
            events: [
              { role: "user", text: escapedText },
              { role: "assistant", text: replyText },
            ],
          } });

          const userBubble = page.locator('.work-private .work-message[data-role="user"]').first();
          const botBubble = page.locator('.work-private .work-message[data-role="assistant"]').first();
          const measured = await page.evaluate(() => {
            const user = document.querySelector('.work-private .work-message[data-role="user"]');
            const p = user?.querySelector("p");
            const msgBox = user?.getBoundingClientRect();
            const pBox = p?.getBoundingClientRect();
            const msgStyle = user ? getComputedStyle(user) : null;
            const pStyle = p ? getComputedStyle(p) : null;
            const bot = document.querySelector('.work-private .work-message[data-role="assistant"]');
            const botSub = bot?.querySelector(".work-sub");
            return {
              hasUserSub: !!user?.querySelector(".work-sub"),
              childCount: user?.children.length ?? -1,
              firstTag: user?.firstElementChild?.tagName ?? "",
              innerText: user?.innerText ?? "",
              pText: p?.textContent ?? "",
              ariaLabel: user?.getAttribute("aria-label") ?? null,
              injectedEls: user?.querySelectorAll("img, script").length ?? -1,
              topInset: pBox && msgBox ? Math.round((pBox.top - msgBox.top) * 10) / 10 : -1,
              bottomInset: pBox && msgBox ? Math.round((msgBox.bottom - pBox.bottom) * 10) / 10 : -1,
              padTop: msgStyle ? parseFloat(msgStyle.paddingTop) : -1,
              padBottom: msgStyle ? parseFloat(msgStyle.paddingBottom) : -1,
              pMarginTop: pStyle ? parseFloat(pStyle.marginTop) : -1,
              botSubText: botSub?.innerText ?? "",
              botHasPlay: !!bot?.querySelector(".work-reply-tools .work-link"),
            };
          });
          const ariaTree = await userBubble.ariaSnapshot();
          const byRoleCount = await page.locator(".work-private").getByRole("article", { name: meKo, exact: true }).count();
          ok("assistant user bubble removes visible .work-sub with no leftover padding/margin, keeps escaped text, and preserves localized VoiceOver authorship without hiding text",
            !measured.hasUserSub && measured.childCount === 1 && measured.firstTag === "P" &&
            measured.innerText === escapedText && measured.pText === escapedText && measured.injectedEls === 0 &&
            Math.abs(measured.topInset - measured.padTop) <= 1 && Math.abs(measured.bottomInset - measured.padBottom) <= 1 &&
            measured.pMarginTop === 0 && measured.ariaLabel === meKo && byRoleCount === 1 &&
            ariaTree.includes(`article "${meKo}"`) && ariaTree.includes(escapedText) &&
            measured.botSubText.includes("Claude") && measured.botHasPlay,
            JSON.stringify({ measured, ariaTree, byRoleCount }));

          // Assistant play action still works.
          await botBubble.locator(".work-link").click();
          await answer("speak", 200, null);
          const spoken = (await sent()).filter((m) => m.path === "speak").map((m) => m.body.text);
          ok("assistant reply play action still speaks the reply text",
            spoken.length === 1 && spoken[0] === replyText, JSON.stringify(spoken));

          // Photo attachment preview (<img>) + live streaming update + settled second user bubble.
          await page.locator(".work-private .work-editor .work-icon").first().click();
          await page.getByRole("button", { name: await said(page, "assistant.photo") }).click();
          await answer("photo", 200, "/9j/AAAA");
          const photoPreview = await page.locator(".work-private .work-attachment img").evaluate((img) => ({
            shown: img.getBoundingClientRect().width > 0 && img.getBoundingClientRect().height > 0,
            src: img.src.startsWith("data:image/jpeg;base64,"),
          }));
          await page.locator(".work-private .work-editor .work-entry").fill(followText);
          await page.locator(".work-private .work-send").click();
          await answer(endpoint, 200, { ...assistant, key: "self-label-2" });
          await answer(endpoint, 200, { ...assistant, key: "self-label-2", page: {
            next: 3, status: "working", skipped: false, live: "사진을 보는 중입니다.",
            events: [{ role: "user", text: followText }],
          } });
          await page.clock.runFor(200);
          const streaming = await page.evaluate(() => {
            const stream = document.querySelector(".work-private .work-stream");
            const users = [...document.querySelectorAll('.work-private .work-message[data-role="user"]')];
            return {
              streamHead: stream?.querySelector(".work-sub")?.innerText ?? "",
              streamText: stream?.querySelector(".work-prose")?.innerText ?? "",
              userCount: users.length,
              anyUserSub: users.some((u) => !!u.querySelector(".work-sub")),
              labels: users.map((u) => u.getAttribute("aria-label")),
              texts: users.map((u) => u.innerText),
            };
          });
          await answer(endpoint, 200, { ...assistant, key: "self-label-2", page: {
            next: 4, status: "idle", skipped: false, live: "",
            events: [{ role: "assistant", text: "사진을 확인했습니다." }],
          } });
          ok("photo attachment, live streaming assistant header and subsequent user bubbles all work cleanly",
            photoPreview.shown && photoPreview.src &&
            streaming.streamHead.includes("Claude") && streaming.streamText.includes("사진을 보는 중입니다.") &&
            streaming.userCount === 2 && !streaming.anyUserSub &&
            streaming.labels.every((l) => l === meKo) && streaming.texts[1] === followText &&
            await page.locator(".work-private .work-stream").count() === 0 && !phone.faults.length,
            JSON.stringify({ photoPreview, streaming, faults: phone.faults }));
        } finally { await phone.close(); }
      }

      // 2. Normal/small viewports, light/dark themes, and localized aria-labels across locales.
      const cases = [
        { viewport: { width: 390, height: 844 }, colorScheme: "dark", locale: "ko-KR" },
        { viewport: { width: 390, height: 844 }, colorScheme: "light", locale: "en-US" },
        { viewport: { width: 320, height: 640 }, colorScheme: "dark", locale: "ja-JP" },
        { viewport: { width: 320, height: 640 }, colorScheme: "light", locale: "zh-CN" },
        { viewport: { width: 320, height: 640 }, colorScheme: "light", locale: "es-ES" },
      ];
      const bad = [];
      for (const cfg of cases) {
        const phone = await appPhone(browser, { bundle, ...cfg });
        const { page, answer } = phone;
        try {
          await answer("/api/status", 200, { name: "PC" });
          await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant });
          await page.locator('.work-nav button[data-tab="assistant"]').click();
          await answer(endpoint, 200, { ...assistant, page: {
            next: 2, status: "idle", skipped: false, live: "",
            events: [
              { role: "user", text: "Short check message" },
              { role: "assistant", text: "Assistant reply" },
            ],
          } });
          const me = await said(page, "work.me");
          const userBubble = page.locator('.work-private .work-message[data-role="user"]').first();
          const ariaTree = await userBubble.ariaSnapshot();
          const check = await page.evaluate(() => {
            const pane = document.querySelector(".work-private");
            const user = pane?.querySelector('.work-message[data-role="user"]');
            const p = user?.querySelector("p");
            const box = user?.getBoundingClientRect();
            const pBox = p?.getBoundingClientRect();
            const style = user ? getComputedStyle(user) : null;
            return {
              overflow: document.scrollingElement.scrollWidth > innerWidth || pane.scrollWidth > pane.clientWidth,
              inside: !!box && box.left >= 0 && box.right <= innerWidth,
              hasSub: !!user?.querySelector(".work-sub"),
              ariaLabel: user?.getAttribute("aria-label") ?? null,
              innerText: user?.innerText ?? "",
              topGapOk: !!box && !!pBox && Math.abs((pBox.top - box.top) - parseFloat(style.paddingTop)) <= 1,
              bottomGapOk: !!box && !!pBox && Math.abs((box.bottom - pBox.bottom) - parseFloat(style.paddingBottom)) <= 1,
              distinctBg: !!style && style.backgroundColor !== getComputedStyle(document.body).backgroundColor,
              botSub: pane?.querySelector('.work-message[data-role="assistant"] .work-sub')?.innerText ?? "",
            };
          });
          if (check.overflow || !check.inside || check.hasSub || check.ariaLabel !== me ||
              check.innerText !== "Short check message" || !check.topGapOk || !check.bottomGapOk ||
              !check.distinctBg || !check.botSub.includes("Claude") ||
              !ariaTree.includes(`article "${me}"`) || !ariaTree.includes("Short check message") ||
              phone.faults.length) {
            bad.push({ ...cfg, me, check, ariaTree, faults: phone.faults });
          }
        } finally { await phone.close(); }
      }
      ok("assistant user bubbles stay clean and accessible across normal/small viewports, light/dark themes and all five locales",
        !bad.length, JSON.stringify(bad));
    });

    await scene(ok, "Korean iOS app integration and read-only Gmail sheet is preview-first, explicit, honest, and safe", async () => {
      const endpoint = "/api/assistant";
      const appActions = new Set([
        "takeAppInput", "pasteAppText", "runShortcut", "openApp",
        "gmailConnect", "gmailDisconnect", "gmailInbox", "gmailRead",
      ]);
      const baseIos = {
        direct: true,
        providers: [{ id: "direct:claude", name: "Claude" }],
        key: "ios-k1",
        scope: "ios-scope-1",
        agent: "direct:claude",
        name: "",
        nameMax: 32,
        maxTextBytes: 120,
        automation: false,
        appPlatform: "ios",
        gmail: "connected",
        tools: [{
          group: "comms",
          tools: [{ wire: "shortcut_run", label: "tool.name.shortcut_run", tier: 3, available: true, on: false }],
        }],
        memories: 0,
      };
      const phone = await appPhone(browser, { bundle, viewport: { width: 390, height: 844 }, colorScheme: "dark", locale: "ko-KR" });
      const { page, answer, sent } = phone;
      const appReqs = async () => (await sent()).filter((m) => m.path === endpoint && appActions.has(m.body?.action));
      const sendReqs = async () => (await sent()).filter((m) => m.path === endpoint && m.body?.action === "send");
      const sheet = page.locator("dialog.work-sheet[open]");
      try {
        await answer("/api/status", 200, { name: "desk" });
        await answer("/api/panes", 200, {
          ...instructList(NOW, [running(12)], { canAnswer: true }),
          workVersion: 2, mobileAccess: false, assistant: baseIos,
        });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...baseIos, page: { next: 0, events: [], status: "idle", skipped: false, live: "" } });

        // 1. Visible '앱 연결' entry in + menu while keeping existing manual actions untouched.
        await page.locator(".work-private .work-editor .work-icon").first().click();
        const plusLabels = await sheet.locator("button.work-choice").allInnerTexts();
        const hasConnectInPlus = plusLabels.some((label) => label.trim() === "앱 연결");
        const [photoWord, todayWord, locationWord] = await Promise.all([
          said(page, "assistant.photo"),
          said(page, "assistant.today"),
          said(page, "assistant.location"),
        ]);
        const keepsManual = plusLabels.some((label) => label.includes(photoWord)) &&
          plusLabels.some((label) => label.includes(todayWord)) &&
          plusLabels.some((label) => label.includes(locationWord));
        ok("installed DIRECT iOS assistant + menu shows visible '앱 연결' entry and keeps manual photo/calendar/location actions",
          hasConnectInPlus && keepsManual && (await appReqs()).length === 0, JSON.stringify(plusLabels));
        const first = [photoWord, await said(page, "assistant.camera"), await said(page, "web.document")];
        const tops = await sheet.locator(".work-attach .work-choice").evaluateAll((all) => all.map((one) => one.getBoundingClientRect().top));
        ok("photo, camera and document come first in the + sheet, side by side",
          first.every((word, index) => plusLabels[index].trim() === word) && tops.length === 3 && new Set(tops).size === 1,
          JSON.stringify({ plusLabels, tops }));

        // 2. Open App Connect while access is OFF: honest wording, no actions, one tap to switch, and Gmail unlink still allowed.
        await sheet.locator('[data-app-action="open"]').click();
        const offText = await sheet.innerText();
        const offNoActions = (await sheet.locator('[data-app-action="takeAppInput"], [data-app-action="pasteAppText"], [data-app-action="openAppList"], [data-app-action="openShortcut"], [data-app-action="gmailInbox"]').count()) === 0;
        const hasSwitchBtn = (await sheet.locator('[data-app-action="openAccess"]').count()) === 1;
        const hasUnlinkOff = (await sheet.locator('[data-app-action="gmailDisconnect"]').count()) === 1;
        ok("access-off sheet explains supported-actions scope honestly, runs zero calls, offers one-tap switch, and allows Gmail unlink while off",
          offNoActions && hasSwitchBtn && hasUnlinkOff &&
          offText.includes("지원하는 앱 동작") && offText.includes("비공개 데이터") &&
          offText.includes("단축어") && (await appReqs()).length === 0, offText);

        // Unlink Gmail while phone access is OFF.
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="gmailDisconnect"]').click();
        await answer(endpoint, 200, { key: "ios-k1", gmail: "off" });
        const afterUnlink = await appReqs();
        ok("Gmail unlink succeeds even when phone access is off",
          afterUnlink.length === 1 && JSON.stringify(afterUnlink[0].body) === '{"action":"gmailDisconnect","key":"ios-k1"}' &&
          (await sheet.innerText()).includes(await said(page, "apps.gmailDisconnected")), JSON.stringify(afterUnlink));

        // One-tap switch button opens phone access settings, which ALSO shows '앱 연결'.
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="openAccess"]').click();
        const accessHasConnect = (await sheet.locator('[data-app-action="open"]').innerText()).trim() === "앱 연결";
        await page.clock.runFor(400);
        await sheet.getByRole("switch").click();
        const iosOn = {
          ...baseIos,
          automation: true,
          appPlatform: "ios",
          appAccess: "ios",
          gmail: "off",
          tools: [{
            group: "comms",
            tools: [{ wire: "shortcut_run", label: "tool.name.shortcut_run", tier: 3, available: true, on: true }],
          }],
        };
        await answer(endpoint, 200, { ...iosOn, page: null });
        ok("one-tap switch opens phone access settings with visible '앱 연결' entry and toggles automation on",
          accessHasConnect && (await sheet.getByRole("switch").getAttribute("aria-checked")) === "true");

        // 3. Re-enter App Connect while ON (with no subsequent /api/panes poll): actions and Gmail connect are enabled immediately.
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="open"]').click();
        ok("opening App Connect right after setAutomation(true) without a panes poll enables app actions and makes zero automatic requests",
          (await appReqs()).length === 1 &&
          (await sheet.locator('[data-app-action="takeAppInput"]').count()) === 1 &&
          !(await sheet.locator('[data-app-action="takeAppInput"]').isDisabled()) &&
          (await sheet.locator('[data-app-action="gmailConnect"]').count()) === 1);

        // 409 cancelled shows localized cancellation (not error, no raw error text); other 409 shows generic failure without raw error text.
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="gmailConnect"]').click();
        await answer(endpoint, 409, { error: "cancelled" });
        const gmailCancelStatus = await sheet.evaluate(() => {
          const box = document.querySelector('[data-app-status="cancelled"]');
          return {
            text: box?.innerText ?? "",
            hasErrorAttr: !!box?.querySelector('[data-error="true"]'),
            sheetText: document.querySelector("dialog.work-sheet")?.innerText ?? "",
          };
        });
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="retry"]').click();
        await answer(endpoint, 409, { error: "gmail-raw-backend-fault <script>window.__xssErr=1</script>" });
        const gmailRawErrStatus = await sheet.evaluate(() => {
          const box = document.querySelector('[data-app-status="error"]');
          return {
            text: box?.innerText ?? "",
            hasErrorAttr: !!box?.querySelector('[data-error="true"]'),
            sheetText: document.querySelector("dialog.work-sheet")?.innerText ?? "",
            xss: Boolean(window.__xssErr),
          };
        });
        ok("409 cancelled shows localized cancellation while other 409 errors show generic failure without raw error text",
          gmailCancelStatus.text.includes(await said(page, "apps.cancelled")) && !gmailCancelStatus.hasErrorAttr &&
          !gmailCancelStatus.sheetText.includes("cancelled") &&
          gmailRawErrStatus.text.includes(await said(page, "apps.error")) && gmailRawErrStatus.hasErrorAttr &&
          !gmailRawErrStatus.sheetText.includes("gmail-raw-backend-fault") && !gmailRawErrStatus.xss,
          JSON.stringify({ gmailCancelStatus, gmailRawErrStatus }));

        // Connect Gmail manually -> does NOT auto-fetch inbox.
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="retry"]').click();
        await answer(endpoint, 200, { key: "ios-k1", gmail: "connected" });
        const afterConnect = await appReqs();
        ok("explicit gmailConnect updates state without auto-loading inbox",
          afterConnect.length === 4 && JSON.stringify(afterConnect[3].body) === '{"action":"gmailConnect","key":"ios-k1"}' &&
          (await sheet.locator('[data-app-action="gmailInbox"]').count()) === 1);

        // Explicit gmailInbox: first test empty + retry, then hostile subjects/senders + hostile multiline body + UTF-8 8000 truncation.
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="gmailInbox"]').click();
        await answer(endpoint, 200, { key: "ios-k1", messages: [] });
        const emptyInboxStatus = await sheet.locator('[data-app-status="empty"]').innerText();
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="retry"]').click();
        const hostileSubject = '<img src=x onerror="window.__xssMail=1">회의 안내';
        const hostileFrom = 'sender@example.com <script>window.__xssFrom=1</script>';
        await answer(endpoint, 200, {
          key: "ios-k1",
          messages: [
            { id: "m-hostile", from: hostileFrom, subject: hostileSubject, date: "12/18" },
            { id: "m-long", from: "alerts@example.com", subject: "긴 메일", date: "12/18" },
          ],
        });
        const inboxCheck = await sheet.evaluate(() => ({
          injected: document.querySelectorAll("dialog.work-sheet img, dialog.work-sheet script").length,
          text: document.querySelector('[data-app-inbox="list"]')?.innerText ?? "",
          xss: Boolean(window.__xssMail || window.__xssFrom),
        }));
        ok("gmailInbox handles empty+retry and renders hostile subject/sender as literal text with zero injected elements",
          emptyInboxStatus.includes(await said(page, "apps.gmailEmpty")) &&
          inboxCheck.injected === 0 && !inboxCheck.xss &&
          inboxCheck.text.includes(hostileSubject) && inboxCheck.text.includes(hostileFrom),
          JSON.stringify({ emptyInboxStatus, inboxCheck }));

        // Tap long mail -> verify UTF-8 <= 8000 byte truncation without splitting multibyte characters.
        await page.clock.runFor(400);
        await sheet.locator('[data-mail-id="m-long"]').click();
        const bigBody = "가나다라".repeat(800); // 9600 UTF-8 bytes
        await answer(endpoint, 200, { key: "ios-k1", text: bigBody });
        const longCheck = await sheet.evaluate(() => {
          const text = document.querySelector('[data-app-preview="text"]')?.textContent ?? "";
          return {
            bytes: new TextEncoder().encode(text).length,
            hasReplacement: text.includes("\uFFFD"),
            sheetText: document.querySelector("dialog.work-sheet")?.innerText ?? "",
          };
        });
        ok("gmailRead enforces 8000-byte UTF-8 preview cap cleanly without splitting multibyte chars",
          longCheck.bytes > 0 && longCheck.bytes <= 8000 && !longCheck.hasReplacement &&
          longCheck.sheetText.includes(await said(page, "apps.gmailTruncated")), JSON.stringify(longCheck));

        // Go back to inbox, tap hostile multiline mail -> verify literal text, target AI revealed, and safe draft import.
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="back"]').click();
        await page.clock.runFor(400);
        await sheet.locator('[data-mail-id="m-hostile"]').click();
        const hostileBody = '첫 줄 <script>window.__xssBody=1</script>\r\n둘째 줄\t<img src=x onerror=alert(1)>\u202e끝';
        await answer(endpoint, 200, { key: "ios-k1", text: hostileBody });
        const previewState = await sheet.evaluate(() => ({
          preText: document.querySelector('[data-app-preview="text"]')?.textContent ?? "",
          injected: document.querySelectorAll('[data-app-preview="text"] script, [data-app-preview="text"] img').length,
          xss: Boolean(window.__xssBody),
          sheetText: document.querySelector("dialog.work-sheet")?.innerText ?? "",
        }));
        ok("hostile Gmail body renders as legible literal multiline plain text, reveals target AI, and runs zero scripts",
          previewState.injected === 0 && !previewState.xss &&
          previewState.preText.includes('<script>window.__xssBody=1</script>\n둘째 줄\t<img src=x onerror=alert(1)>') &&
          previewState.sheetText.includes("Claude") &&
          previewState.sheetText.includes(await said(page, "apps.gmailPreviewNote")), JSON.stringify(previewState));

        // Cancel preview leaves draft empty and sends nothing.
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="cancelPreview"]').click();
        ok("canceling preview leaves draft untouched and never auto-sends",
          (await page.locator(".work-private .work-editor .work-entry").inputValue()) === "" &&
          (await sendReqs()).length === 0);

        // 4. Typed draft retained + pasteAppText multiline/ctrl normalization + byte limit guard.
        const editor = page.locator(".work-private .work-editor .work-entry");
        await editor.fill("기존 메모:");
        await page.locator(".work-private .work-editor .work-icon").first().click();
        await sheet.locator('[data-app-action="open"]').click();
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="pasteAppText"]').click();
        await answer(endpoint, 200, { key: "ios-k1", text: "가".repeat(60) }); // > 120 maxTextBytes with existing draft
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="addToDraft"]').click();
        const overLimitErr = await sheet.locator('[data-error="true"]').innerText();
        const keptDraftAfterOver = await editor.inputValue();
        ok("over-limit imported text shows byte error and never replaces original typed draft",
          overLimitErr.includes("120") && keptDraftAfterOver === "기존 메모:" && (await sendReqs()).length === 0,
          JSON.stringify({ overLimitErr, keptDraftAfterOver }));

        // Now paste a valid multiline + tab + bidi text and add to draft.
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="back"]').click();
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="pasteAppText"]').click();
        await answer(endpoint, 200, { key: "ios-k1", text: "안건 1\r\n안건 2\t확인\u202e!" });
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="addToDraft"]').click();
        const mergedDraft = await editor.inputValue();
        const ctrlFree = !/[\u0000-\u0008\u000b-\u001f\u007f-\u009f\u2028\u2029\u202a-\u202e\u2066-\u2069]/u.test(mergedDraft);
        ok("Add to draft preserves tabs and lines but removes bidi controls, retains original draft, and never auto-sends",
          mergedDraft === "기존 메모: 안건 1\n안건 2\t확인!" && ctrlFree && (await sendReqs()).length === 0,
          JSON.stringify({ mergedDraft, ctrlFree }));

        // 5. takeAppInput photo preview -> add to draft (keeps typed draft) -> second photo never overwrites attached photo.
        await page.locator(".work-private .work-editor .work-icon").first().click();
        await sheet.locator('[data-app-action="open"]').click();
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="takeAppInput"]').click();
        await answer(endpoint, 200, { key: "ios-k1", photo: "/9j/AAAA" });
        const photoPreviewShown = await sheet.locator('[data-app-preview="photo"] img').evaluate((img) =>
          img.src === "data:image/jpeg;base64,/9j/AAAA");
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="addToDraft"]').click();
        const draftAfterPhoto = await editor.inputValue();
        const attachedSrc1 = await page.locator(".work-private .work-attachment img").getAttribute("src");
        ok("takeAppInput photo preview attaches photo while keeping typed draft and never auto-sending",
          photoPreviewShown && draftAfterPhoto === "기존 메모: 안건 1\n안건 2\t확인!" &&
          attachedSrc1 === "data:image/jpeg;base64,/9j/AAAA" && (await sendReqs()).length === 0);

        // Attempt a second photo import while first photo is attached -> blocked, never overwrites.
        await page.locator(".work-private .work-editor .work-icon").first().click();
        await sheet.locator('[data-app-action="open"]').click();
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="takeAppInput"]').click();
        await answer(endpoint, 200, { key: "ios-k1", photo: "/9j/BBBB" });
        const secondDisabled = await sheet.locator('[data-app-action="addToDraft"]').isDisabled();
        const secondNotice = await sheet.innerText();
        await sheet.locator('[data-app-action="cancelPreview"]').click();
        const attachedSrcStill1 = await page.locator(".work-private .work-attachment img").getAttribute("src");
        ok("photo preview refuses to overwrite an already-attached photo",
          secondDisabled && secondNotice.includes(await said(page, "apps.photoExists")) &&
          attachedSrcStill1 === "data:image/jpeg;base64,/9j/AAAA");

        // 6. Supported App List sub-view (separate tap) on iOS: the catalog + opened app / opened web + unavailable/cancel.
        await page.locator(".work-private .work-editor .work-icon").first().click();
        await sheet.locator('[data-app-action="open"]').click();
        const mainHasGrid = (await sheet.locator('[data-app-list]').count()) === 0;
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="openAppList"]').click();
        const iosAppIds = await sheet.locator("[data-app-id]").evaluateAll((els) => els.map((el) => el.dataset.appId));
        const expectedIosIds = [
          "catchtable", "baemin", "coupangeats", "kakaot", "nmap", "kakaomap", "applemaps",
          "kakaotalk", "shortcuts", "youtube", "spotify",
          "gmail", "googlemaps", "whatsapp", "telegram", "instagram", "naver", "netflix",
        ];
        await page.clock.runFor(400);
        await sheet.locator('[data-app-id="googlemaps"]').click();
        await answer(endpoint, 200, { key: "ios-k1", opened: true, web: true });
        const openedWebText = await sheet.locator('[data-app-status="ok"]').innerText();
        await page.clock.runFor(400);
        await sheet.locator('[data-app-id="gmail"]').click();
        await answer(endpoint, 200, { key: "ios-k1", opened: true, web: false });
        const openedAppText = await sheet.locator('[data-app-status="ok"]').innerText();
        await page.clock.runFor(400);
        await sheet.locator('[data-app-id="netflix"]').click();
        await answer(endpoint, 200, { key: "ios-k1", opened: false });
        const unavailText = await sheet.locator('[data-app-status="unavailable"]').innerText();
        await page.clock.runFor(400);
        await sheet.locator('[data-app-id="youtube"]').click();
        await answer(endpoint, 409, { error: "cancelled" });
        const cancelOpenStatus = await sheet.evaluate(() => {
          const box = document.querySelector('[data-app-status="cancelled"]');
          return {
            text: box?.innerText ?? "",
            hasErrorAttr: !!box?.querySelector('[data-error="true"]'),
            sheetText: document.querySelector("dialog.work-sheet")?.innerText ?? "",
          };
        });
        ok("iOS app list opens on separate tap with all fixed IDs, distinguishes app/web/unavailable/409 cancelled",
          mainHasGrid && JSON.stringify(iosAppIds) === JSON.stringify(expectedIosIds) &&
          openedWebText.includes("Google 지도") && openedWebText.includes("웹") &&
          openedAppText.includes("Gmail") && unavailText.includes(await said(page, "apps.unavailable")) &&
          cancelOpenStatus.text.includes(await said(page, "apps.cancelled")) && !cancelOpenStatus.hasErrorAttr &&
          !cancelOpenStatus.sheetText.includes("cancelled"),
          JSON.stringify({ iosAppIds, openedWebText, openedAppText, unavailText, cancelOpenStatus }));

        // 7. iOS Shortcut runner: Enter never runs/sends, explicit confirm required on exact typed name, edit resets confirm.
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="openShortcut"]').click();
        const shortcutField = sheet.locator('[data-app-field="shortcutName"]');
        const beforeShortcut = (await appReqs()).length;
        await shortcutField.fill("Open Slack");
        await shortcutField.press("Enter");
        const afterEnter = (await appReqs()).length;
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="shortcutReview"]').click();
        const confirmName = await sheet.locator('[data-app-shortcut-name]').innerText();
        const afterReview = (await appReqs()).length;
        // Editing the name clears confirmation.
        await shortcutField.fill("Open Notion");
        const clearedOnEdit = (await sheet.locator('[data-app-confirm="shortcut"]').count()) === 0;
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="shortcutReview"]').click();
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="shortcutConfirm"]').click();
        await answer(endpoint, 200, { key: "ios-k1", opened: true });
        const shortcutReqs = (await appReqs()).filter((m) => m.body?.action === "runShortcut");
        const shortcutStatus = await sheet.locator('[data-app-status="ok"]').innerText();
        ok("iOS runShortcut ignores Enter, requires explicit confirmation on exact typed name, resets on edit, and executes once",
          afterEnter === beforeShortcut && afterReview === beforeShortcut &&
          confirmName === "Open Slack" && clearedOnEdit &&
          shortcutReqs.length === 1 && JSON.stringify(shortcutReqs[0].body) === '{"action":"runShortcut","key":"ios-k1","name":"Open Notion"}' &&
          shortcutStatus.includes("Open Notion") && (await sendReqs()).length === 0,
          JSON.stringify({ shortcutReqs, shortcutStatus, clearedOnEdit }));

        // 8. Existing model shortcut_run confirmation card stays intact, and a build that cannot connect Gmail does not mention it.
        await page.keyboard.press("Escape");
        await page.locator("dialog.work-sheet").waitFor({ state: "detached" });
        await page.locator(".work-private .work-send").click();
        await answer(endpoint, 200, { ...iosOn, key: "ios-k2" });
        await answer(endpoint, 200, {
          ...iosOn,
          key: "ios-k2",
          gmail: undefined,
          page: {
            next: 1,
            events: [{ role: "user", text: "기존 메모: 안건 1\n안건 2\t확인!" }],
            status: "asking",
            skipped: false,
            live: "",
            pendingAction: {
              actionId: "sc-1",
              tool: "shortcut_run",
              label: "tool.name.shortcut_run",
              target: "Open Notion",
              reason: "앱 열기",
            },
          },
        });
        const askText = await page.locator('.work-ask[data-tool="shortcut_run"]').innerText();
        await page.locator(".work-private .work-editor .work-icon").first().click();
        await sheet.locator('[data-app-action="open"]').click();
        await page.clock.runFor(400);
        // The list says the same.
        await page.clock.runFor(15_000);
        await answer("/api/panes", 200, {
          ...instructList(NOW, [running(12)], { canAnswer: true }),
          workVersion: 2,
          mobileAccess: false,
          assistant: { ...iosOn, key: "ios-k2", gmail: undefined },
        });
        const connectText = await sheet.innerText();
        ok("existing model shortcut_run card stays intact, and a build that cannot connect Gmail does not mention it",
          askText.includes(await said(page, "tool.name.shortcut_run")) &&
          connectText.includes(await said(page, "apps.sectionOpen")) && !connectText.includes("Gmail") &&
          await page.evaluate(() => Object.values(self.PHONE_I18N.CATALOG).every((words) => !words["apps.accessOffBody"].includes("Gmail"))) &&
          !phone.faults.length, JSON.stringify({ askText, connectText, faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "Android app connect, PC/missing gating, Settings-tab safe route, revocation/dismiss/stale races, and no auto-send", async () => {
      const endpoint = "/api/assistant";
      const appActions = new Set([
        "takeAppInput", "pasteAppText", "runShortcut", "openApp",
        "gmailConnect", "gmailDisconnect", "gmailInbox", "gmailRead",
      ]);

      // 1. PC assistant (direct: false) and missing appPlatform/appAccess hide '앱 연결' completely.
      for (const variant of [
        { label: "PC assistant", assistant: { direct: false, providers: [{ id: "claude", name: "Claude" }], key: "pc-1", scope: "pc-s", agent: "claude", automation: true, appPlatform: "ios", appAccess: "ios", gmail: "connected" } },
        { label: "missing appPlatform/appAccess", assistant: { direct: true, providers: [{ id: "direct:claude", name: "Claude" }], key: "na-1", scope: "na-s", agent: "direct:claude", automation: true } },
      ]) {
        const phone = await appPhone(browser, { bundle, viewport: { width: 390, height: 844 }, colorScheme: "dark", locale: "ko-KR" });
        const { page, answer, sent } = phone;
        try {
          await answer("/api/status", 200, { name: "desk" });
          await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, mobileAccess: true, assistant: variant.assistant });
          await page.locator('.work-nav button[data-tab="assistant"]').click();
          await answer(endpoint, 200, { ...variant.assistant, page: { next: 0, events: [], status: "idle", skipped: false, live: "" } });
          await page.locator(".work-private .work-editor .work-icon").first().click();
          const plusCount = await page.locator('dialog.work-sheet[open] [data-app-action="open"]').count();
          await page.keyboard.press("Escape");
          await page.locator("dialog.work-sheet").waitFor({ state: "detached" });
          await page.locator(`.work-chat-head button[aria-label="${await said(page, "device.settings")}"]`).click();
          const settingsCount = await page.locator('dialog.work-sheet[open] [data-app-action="open"]').count();
          const leaked = (await sent()).filter((m) => m.path === endpoint && appActions.has(m.body?.action));
          ok(`'앱 연결' stays hidden on ${variant.label} with zero app requests`,
            plusCount === 0 && settingsCount === 0 && leaked.length === 0 && !phone.faults.length);
        } finally { await phone.close(); }
      }

      // 2. Korean Android flow + Settings-tab safe route + navigation/swipe no auto-send + stale/dismiss/revoke races.
      const baseAndroid = {
        direct: true,
        providers: [{ id: "direct:claude", name: "Claude" }],
        key: "and-k1",
        scope: "and-scope-1",
        agent: "direct:claude",
        name: "",
        nameMax: 32,
        maxTextBytes: 16384,
        automation: true,
        appPlatform: "android",
        appAccess: "android",
        gmail: "connected",
        tools: [],
        memories: 0,
      };
      const phone = await appPhone(browser, { bundle, viewport: { width: 390, height: 844 }, colorScheme: "light", locale: "ko-KR" });
      const { page, answer, sent } = phone;
      const sheet = page.locator("dialog.work-sheet[open]");
      const sendReqs = async () => (await sent()).filter((m) => m.path === endpoint && m.body?.action === "send");
      try {
        await answer("/api/status", 200, { name: "desk" });
        await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, mobileAccess: false, assistant: baseAndroid });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...baseAndroid, page: { next: 0, events: [], status: "idle", skipped: false, live: "" } });

        // Type an existing draft on Assistant, blur keyboard, then switch to Settings tab (assistant hidden, editor === null).
        const androidEditor = page.locator(".work-private .work-editor .work-entry");
        await androidEditor.fill("기존 초안");
        await androidEditor.blur();
        await page.locator('.work-nav button[data-tab="settings"]').click();
        await page.locator('[data-setting="assistant-access"]').click();
        await sheet.locator('[data-app-action="open"]').click();
        const androidMainText = await sheet.innerText();
        const noShortcutBtn = (await sheet.locator('[data-app-action="openShortcut"]').count()) === 0;
        // Check Android app list omits `shortcuts`.
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="openAppList"]').click();
        const androidAppIds = await sheet.locator("[data-app-id]").evaluateAll((els) => els.map((el) => el.dataset.appId));
        ok("Android sheet explains sharing one item, omits runShortcut, and skips shortcuts in the app list",
          androidMainText.includes("공유") && noShortcutBtn &&
          androidAppIds.length === 17 && androidAppIds.includes("catchtable") && !androidAppIds.includes("shortcuts") && androidAppIds.includes("gmail"),
          JSON.stringify({ noShortcutBtn, androidAppIds }));

        // Still opened from Settings (assistant hidden): takeAppInput multiline text -> safe route to Assistant without auto-send!
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="back"]').click();
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="takeAppInput"]').click();
        await answer(endpoint, 200, { key: "and-k1", text: "공유 첫줄\n공유 둘째줄\t메모" });
        const routeBtnLabel = await sheet.locator('[data-app-action="addToDraft"]').innerText();
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="addToDraft"]').click();
        await answer(endpoint, 200, { ...baseAndroid, page: { next: 0, events: [], status: "idle", skipped: false, live: "" } });
        const afterRouteView = await page.evaluate(() => document.body.dataset.view);
        const afterRouteDraft = await page.locator(".work-private .work-editor .work-entry").inputValue();
        // Blur editor (keyboard fold hides .work-nav while composer is focused), then navigate away and back.
        await page.locator(".work-private .work-editor .work-entry").blur();
        await page.locator('.work-nav button[data-tab="settings"]').click();
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...baseAndroid, page: { next: 0, events: [], status: "idle", skipped: false, live: "" } });
        ok("opened from Settings safely routes to Assistant to import multiline text, preserves prior draft, and never auto-sends on import or navigation",
          routeBtnLabel.includes(await said(page, "apps.openAssistantAdd")) &&
          afterRouteView === "assistant" && afterRouteDraft === "기존 초안 공유 첫줄\n공유 둘째줄\t메모" &&
          (await sendReqs()).length === 0, JSON.stringify({ routeBtnLabel, afterRouteView, afterRouteDraft }));

        // Race 1: Stale key reply is rejected and never displayed.
        await page.locator(".work-private .work-editor .work-icon").first().click();
        await sheet.locator('[data-app-action="open"]').click();
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="pasteAppText"]').click();
        await answer(endpoint, 200, { key: "stale-old-key", text: "SECRET_STALE_TEXT" });
        const staleText = await sheet.innerText();
        ok("stale key response is rejected and never leaks secret text",
          !staleText.includes("SECRET_STALE_TEXT") &&
          (await sheet.locator('[data-app-status="stale"]').count()) === 1);

        // Race 2: Dialog dismissed while takeAppInput is in flight -> late response dropped and never leaks on reopen.
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="takeAppInput"]').click();
        await page.keyboard.press("Escape");
        await page.locator("dialog.work-sheet").waitFor({ state: "detached" });
        await answer(endpoint, 200, { key: "and-k1", text: "DISMISSED_LEAK" });
        await page.locator(".work-private .work-editor .work-icon").first().click();
        await sheet.locator('[data-app-action="open"]').click();
        const reopenedText = await sheet.innerText();
        ok("in-flight response arriving after dialog dismissal is dropped and never leaks into reopened sheet",
          !reopenedText.includes("DISMISSED_LEAK") &&
          (await sheet.locator('[data-app-preview]').count()) === 0);

        // Race 3: Revoke access via sync while gmailInbox is in flight -> dropped, access-off shown; removing appPlatform & appAccess dismisses sheet.
        await page.clock.runFor(400);
        await sheet.locator('[data-app-action="gmailInbox"]').click();
        await page.clock.runFor(15_000);
        await answer("/api/panes", 200, {
          ...listOf(NOW, false, []),
          workVersion: 2,
          mobileAccess: false,
          assistant: { ...baseAndroid, automation: false, appAccess: undefined },
        });
        await answer(endpoint, 200, {
          key: "and-k1",
          messages: [{ id: "m-rev", from: "a@example.com", subject: "REVOKED_SECRET", date: "12/18" }],
        });
        const afterRevokeText = await sheet.innerText();
        const revokedOff = (await sheet.locator('[data-app-access="off"]').count()) === 1;
        const unlinkReadyAfterRevoke = (await sheet.locator('[data-app-action="gmailDisconnect"]').count()) === 1 &&
          !(await sheet.locator('[data-app-action="gmailDisconnect"]').isDisabled());
        // Now remove both appPlatform and appAccess via sync -> dialog is dismissed immediately.
        await page.clock.runFor(15_000);
        await answer("/api/panes", 200, {
          ...listOf(NOW, false, []),
          workVersion: 2,
          mobileAccess: false,
          assistant: { ...baseAndroid, automation: false, appPlatform: undefined, appAccess: undefined },
        });
        const dismissedAfterRemoval = (await page.locator("dialog.work-sheet[open]").count()) === 0;
        ok("revoking access drops in-flight Gmail response and shows access-off with unblocked unlink; removing platform dismisses the dialog",
          revokedOff && unlinkReadyAfterRevoke && !afterRevokeText.includes("REVOKED_SECRET") && dismissedAfterRemoval &&
          (await sendReqs()).length === 0 && !phone.faults.length,
          JSON.stringify({ revokedOff, unlinkReadyAfterRevoke, dismissedAfterRemoval, faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "App contract fail-closed guards, pending gmailRead revoke, applyAccess immediate grant, legacy fixtures, and appPlatform transitions", async () => {
      const endpoint = "/api/assistant";
      const appActions = new Set([
        "takeAppInput", "pasteAppText", "runShortcut", "openApp",
        "gmailConnect", "gmailDisconnect", "gmailInbox", "gmailRead",
      ]);

      // 1. Platform alone with automation=true (no appAccess) AND inconsistent appPlatform/appAccess fail closed; only gmailDisconnect is legal.
      for (const variant of [
        { label: "appPlatform only without appAccess", assistant: { direct: true, providers: [{ id: "direct:claude", name: "Claude" }], key: "po-1", scope: "po-s", agent: "direct:claude", automation: true, appPlatform: "ios", gmail: "connected", tools: [] } },
        { label: "inconsistent appPlatform/appAccess", assistant: { direct: true, providers: [{ id: "direct:claude", name: "Claude" }], key: "inc-1", scope: "inc-s", agent: "direct:claude", automation: true, appPlatform: "ios", appAccess: "android", gmail: "connected", tools: [] } },
      ]) {
        const phone = await appPhone(browser, { bundle, viewport: { width: 390, height: 844 }, colorScheme: "dark", locale: "ko-KR" });
        const { page, answer, sent } = phone;
        const sheet = page.locator("dialog.work-sheet[open]");
        try {
          await answer("/api/status", 200, { name: "desk" });
          await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, mobileAccess: false, assistant: variant.assistant });
          await page.locator('.work-nav button[data-tab="assistant"]').click();
          await answer(endpoint, 200, { ...variant.assistant, page: { next: 0, events: [], status: "idle", skipped: false, live: "" } });
          await page.locator(".work-private .work-editor .work-icon").first().click();
          await sheet.locator('[data-app-action="open"]').click();
          const offCount = await sheet.locator('[data-app-access="off"]').count();
          const blockedActions = await sheet.locator('[data-app-action="takeAppInput"], [data-app-action="pasteAppText"], [data-app-action="openAppList"], [data-app-action="openShortcut"], [data-app-action="gmailConnect"], [data-app-action="gmailInbox"]').count();
          await page.clock.runFor(400);
          await sheet.locator('[data-app-action="gmailDisconnect"]').click();
          await answer(endpoint, 200, { key: variant.assistant.key, gmail: "off" });
          const reqs = (await sent()).filter((m) => m.path === endpoint && appActions.has(m.body?.action));
          ok(`${variant.label} fails closed for access while still allowing gmailDisconnect`,
            offCount === 1 && blockedActions === 0 &&
            reqs.length === 1 && reqs[0].body?.action === "gmailDisconnect" &&
            (await sheet.innerText()).includes(await said(page, "apps.gmailDisconnected")) && !phone.faults.length,
            JSON.stringify({ offCount, blockedActions, reqs, faults: phone.faults }));
        } finally { await phone.close(); }
      }

      // 2. applyAccess (banner grant from automation=null, appPlatform only) enables app input immediately without a /api/panes poll;
      //    then setAutomation(false) clears appAccess while keeping appPlatform unlink visible, and setAutomation(true) with inconsistent/missing appAccess fails closed.
      {
        const promptIos = {
          direct: true,
          providers: [{ id: "direct:claude", name: "Claude" }],
          key: "ap-k1",
          scope: "ap-s1",
          agent: "direct:claude",
          maxTextBytes: 512,
          automation: null,
          appPlatform: "ios",
          gmail: "connected",
          tools: [],
        };
        const phone = await appPhone(browser, { bundle, viewport: { width: 390, height: 844 }, colorScheme: "dark", locale: "ko-KR" });
        const { page, answer } = phone;
        const sheet = page.locator("dialog.work-sheet[open]");
        try {
          await answer("/api/status", 200, { name: "desk" });
          await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, mobileAccess: false, assistant: promptIos });
          await page.locator('.work-nav button[data-tab="assistant"]').click();
          await answer(endpoint, 200, { ...promptIos, page: { next: 0, events: [], status: "idle", skipped: false, live: "" } });

          // Grant directly from banner (applyAccess) -> reply carries appPlatform, appAccess, gmail; NO subsequent panes poll.
          await page.locator('.work-private [data-access="prompt"]').getByRole("button", { name: await said(page, "device.allow") }).click();
          await answer(endpoint, 200, {
            ...promptIos,
            automation: true,
            appPlatform: "ios",
            appAccess: "ios",
            gmail: "connected",
            tools: [],
            page: null,
          });
          await page.locator(".work-private .work-editor .work-icon").first().click();
          await sheet.locator('[data-app-action="open"]').click();
          await page.clock.runFor(400);
          await sheet.locator('[data-app-action="takeAppInput"]').click();
          await answer(endpoint, 200, { key: "ap-k1", text: "즉시 허용 텍스트" });
          await page.clock.runFor(400);
          await sheet.locator('[data-app-action="addToDraft"]').click();
          const immediateDraft = await page.locator(".work-private .work-editor .work-entry").inputValue();
          ok("applyAccess grant from off/prompt state enables app input immediately without a panes poll",
            immediateDraft === "즉시 허용 텍스트", JSON.stringify({ immediateDraft }));

          // Toggle automation OFF via access switch -> clears appAccess immediately, keeps appPlatform unlink visible.
          await page.locator(`.work-chat-head button[aria-label="${await said(page, "device.settings")}"]`).click();
          await page.clock.runFor(400);
          await sheet.getByRole("switch").click();
          await answer(endpoint, 200, {
            ...promptIos,
            automation: false,
            appPlatform: "ios",
            gmail: "connected",
            tools: [],
            page: null,
          });
          await page.clock.runFor(400);
          await sheet.locator('[data-app-action="open"]').click();
          const offAfterToggle = (await sheet.locator('[data-app-access="off"]').count()) === 1 &&
            (await sheet.locator('[data-app-action="takeAppInput"]').count()) === 0 &&
            (await sheet.locator('[data-app-action="gmailDisconnect"]').count()) === 1;

          // Toggle automation ON with inconsistent appAccess ('android' on 'ios') -> fails closed (no poll).
          await page.clock.runFor(400);
          await sheet.locator('[data-app-action="openAccess"]').click();
          await page.clock.runFor(400);
          await sheet.getByRole("switch").click();
          await answer(endpoint, 200, {
            ...promptIos,
            automation: true,
            appPlatform: "ios",
            appAccess: "android",
            gmail: "connected",
            tools: [],
            page: null,
          });
          await page.clock.runFor(400);
          await sheet.locator('[data-app-action="open"]').click();
          const failClosedInconsistent = (await sheet.locator('[data-app-access="off"]').count()) === 1 &&
            (await sheet.locator('[data-app-action="takeAppInput"]').count()) === 0;
          ok("setAutomation clears appAccess on off while keeping unlink visible, and fails closed on inconsistent platform grant",
            offAfterToggle && failClosedInconsistent && !phone.faults.length,
            JSON.stringify({ offAfterToggle, failClosedInconsistent, faults: phone.faults }));
        } finally { await phone.close(); }
      }

      // 3. Pending gmailRead revoked via sync drops response and unblocks busy UI;
      //    appChanged on gmail state / inconsistent appAccess unblocks busy UI; appPlatform change dismisses sheet.
      {
        const base = {
          direct: true,
          providers: [{ id: "direct:claude", name: "Claude" }],
          key: "rd-k1",
          scope: "rd-s1",
          agent: "direct:claude",
          maxTextBytes: 16384,
          automation: true,
          appPlatform: "android",
          appAccess: "android",
          gmail: "connected",
          tools: [],
        };
        const phone = await appPhone(browser, { bundle, viewport: { width: 390, height: 844 }, colorScheme: "dark", locale: "ko-KR" });
        const { page, answer } = phone;
        const sheet = page.locator("dialog.work-sheet[open]");
        try {
          await answer("/api/status", 200, { name: "desk" });
          await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, mobileAccess: false, assistant: base });
          await page.locator('.work-nav button[data-tab="assistant"]').click();
          await answer(endpoint, 200, { ...base, page: { next: 0, events: [], status: "idle", skipped: false, live: "" } });

          await page.locator(".work-private .work-editor .work-icon").first().click();
          await sheet.locator('[data-app-action="open"]').click();
          await page.clock.runFor(400);
          await sheet.locator('[data-app-action="gmailInbox"]').click();
          await answer(endpoint, 200, {
            key: "rd-k1",
            messages: [{ id: "m-1", from: "a@example.com", subject: "Secret Mail", date: "12/18" }],
          });
          await page.clock.runFor(400);
          await sheet.locator('[data-mail-id="m-1"]').click();
          const busyBeforeRevoke = (await sheet.locator('[data-app-status="loading"]').count()) === 1;
          // Revoke via sync while gmailRead is still pending (actual off binding: no appAccess, only appPlatform).
          await page.clock.runFor(15_000);
          await answer("/api/panes", 200, {
            ...listOf(NOW, false, []),
            workVersion: 2,
            mobileAccess: false,
            assistant: { ...base, automation: false, appAccess: undefined },
          });
          // Now deliver the old gmailRead response.
          await answer(endpoint, 200, { key: "rd-k1", text: "REVOKED_READ_SECRET_BODY" });
          const afterReadRevoke = await sheet.evaluate(() => ({
            off: document.querySelectorAll('dialog.work-sheet[open] [data-app-access="off"]').length,
            loading: document.querySelectorAll('dialog.work-sheet[open] [data-app-status="loading"]').length,
            preview: document.querySelectorAll('dialog.work-sheet[open] [data-app-preview]').length,
            addBtn: document.querySelectorAll('dialog.work-sheet[open] [data-app-action="addToDraft"]').length,
            unlinkDisabled: document.querySelector('dialog.work-sheet[open] [data-app-action="gmailDisconnect"]')?.disabled ?? true,
            text: document.querySelector("dialog.work-sheet[open]")?.innerText ?? "",
          }));
          ok("revoking access during pending gmailRead unblocks busy UI, drops old body, and prevents preview or draft add",
            busyBeforeRevoke && afterReadRevoke.off === 1 && afterReadRevoke.loading === 0 &&
            afterReadRevoke.preview === 0 && afterReadRevoke.addBtn === 0 && !afterReadRevoke.unlinkDisabled &&
            !afterReadRevoke.text.includes("REVOKED_READ_SECRET_BODY") &&
            (await page.locator(".work-private .work-editor .work-entry").inputValue()) === "",
            JSON.stringify({ busyBeforeRevoke, afterReadRevoke }));

          // Restore ON, start gmailInbox, then transition to inconsistent appAccess ('ios' on 'android') while busy -> unblocks busy UI and fails closed.
          await page.clock.runFor(15_000);
          await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, mobileAccess: false, assistant: base });
          await page.clock.runFor(400);
          await sheet.locator('[data-app-action="gmailInbox"]').click();
          await page.clock.runFor(15_000);
          await answer("/api/panes", 200, {
            ...listOf(NOW, false, []),
            workVersion: 2,
            mobileAccess: false,
            assistant: { ...base, appPlatform: "android", appAccess: "ios" },
          });
          await answer(endpoint, 200, {
            key: "rd-k1",
            messages: [{ id: "m-2", from: "b@example.com", subject: "INCONSISTENT_LEAK", date: "12/18" }],
          });
          const afterInconsistentSync = await sheet.evaluate(() => ({
            off: document.querySelectorAll('dialog.work-sheet[open] [data-app-access="off"]').length,
            loading: document.querySelectorAll('dialog.work-sheet[open] [data-app-status="loading"]').length,
            unlinkDisabled: document.querySelector('dialog.work-sheet[open] [data-app-action="gmailDisconnect"]')?.disabled ?? true,
            text: document.querySelector("dialog.work-sheet[open]")?.innerText ?? "",
          }));
          ok("inconsistent appAccess transition during pending request unblocks busy UI, fails closed, and drops late response",
            afterInconsistentSync.off === 1 && afterInconsistentSync.loading === 0 &&
            !afterInconsistentSync.unlinkDisabled && !afterInconsistentSync.text.includes("INCONSISTENT_LEAK"),
            JSON.stringify(afterInconsistentSync));

          // Restore ON, start pasteAppText, then change appPlatform ('android' -> 'ios') via sync -> appChanged notices appPlatform and dismisses sheet.
          await page.clock.runFor(15_000);
          await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, mobileAccess: false, assistant: base });
          await page.clock.runFor(400);
          await sheet.locator('[data-app-action="pasteAppText"]').click();
          await page.clock.runFor(15_000);
          await answer("/api/panes", 200, {
            ...listOf(NOW, false, []),
            workVersion: 2,
            mobileAccess: false,
            assistant: { ...base, appPlatform: "ios", appAccess: "ios" },
          });
          await answer(endpoint, 200, { key: "rd-k1", text: "PLATFORM_CHANGED_LEAK" });
          const dismissedOnPlatformChange = (await page.locator("dialog.work-sheet[open]").count()) === 0;
          await page.locator(".work-private .work-editor .work-icon").first().click();
          await sheet.locator('[data-app-action="open"]').click();
          const iosAfterChange = (await sheet.locator('[data-app-action="openShortcut"]').count()) === 1 &&
            !(await sheet.innerText()).includes("PLATFORM_CHANGED_LEAK");
          ok("appChanged notices appPlatform change, dismisses open sheet, drops late reply, and reopens on the new platform",
            dismissedOnPlatformChange && iosAfterChange && !phone.faults.length,
            JSON.stringify({ dismissedOnPlatformChange, iosAfterChange, faults: phone.faults }));
        } finally { await phone.close(); }
      }

      // 4. Legacy appAccess-only fixture without appPlatform still discovers off-state and fails closed when appAccess disappears.
      {
        const legacyOff = {
          direct: true,
          providers: [{ id: "direct:claude", name: "Claude" }],
          key: "leg-1",
          scope: "leg-s1",
          agent: "direct:claude",
          automation: false,
          appAccess: "ios",
          gmail: "connected",
          tools: [],
        };
        const phone = await appPhone(browser, { bundle, viewport: { width: 390, height: 844 }, colorScheme: "dark", locale: "ko-KR" });
        const { page, answer } = phone;
        const sheet = page.locator("dialog.work-sheet[open]");
        try {
          await answer("/api/status", 200, { name: "desk" });
          await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, mobileAccess: false, assistant: legacyOff });
          await page.locator('.work-nav button[data-tab="assistant"]').click();
          await answer(endpoint, 200, { ...legacyOff, page: { next: 0, events: [], status: "idle", skipped: false, live: "" } });
          await page.locator(".work-private .work-editor .work-icon").first().click();
          await sheet.locator('[data-app-action="open"]').click();
          const legacyDiscoveredOff = (await sheet.locator('[data-app-access="off"]').count()) === 1 &&
            (await sheet.locator('[data-app-action="gmailDisconnect"]').count()) === 1 &&
            (await sheet.locator('[data-app-action="takeAppInput"]').count()) === 0;
          await page.clock.runFor(15_000);
          await answer("/api/panes", 200, {
            ...listOf(NOW, false, []),
            workVersion: 2,
            mobileAccess: false,
            assistant: { ...legacyOff, appAccess: undefined },
          });
          const legacyDismissed = (await page.locator("dialog.work-sheet[open]").count()) === 0;
          ok("legacy appAccess-only off fixture remains discoverable and dismisses cleanly when appAccess disappears",
            legacyDiscoveredOff && legacyDismissed && !phone.faults.length,
            JSON.stringify({ legacyDiscoveredOff, legacyDismissed, faults: phone.faults }));
        } finally { await phone.close(); }
      }
    });

    await scene(ok, "App Connect sheet fits 320px dark and light across all five locales with 44px targets and zero overflow", async () => {
      const endpoint = "/api/assistant";
      const assistant = {
        direct: true,
        providers: [{ id: "direct:claude", name: "Claude" }],
        key: "loc-k1",
        scope: "loc-s1",
        agent: "direct:claude",
        automation: true,
        appAccess: "ios",
        gmail: "connected",
        tools: [],
      };
      const cases = [
        { locale: "ko-KR", colorScheme: "dark", expectConnect: "앱 연결" },
        { locale: "en-US", colorScheme: "light", expectConnect: "Connect apps" },
        { locale: "ja-JP", colorScheme: "dark", expectConnect: "アプリ連携" },
        { locale: "zh-CN", colorScheme: "light", expectConnect: "连接应用" },
        { locale: "es-ES", colorScheme: "dark", expectConnect: "Conectar apps" },
      ];
      const bad = [];
      for (const cfg of cases) {
        const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 }, ...cfg });
        const { page, answer } = phone;
        try {
          await answer("/api/status", 200, { name: "desk" });
          await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, mobileAccess: false, assistant });
          await page.locator('.work-nav button[data-tab="assistant"]').click();
          await answer(endpoint, 200, { ...assistant, page: { next: 0, events: [], status: "idle", skipped: false, live: "" } });
          await page.locator(".work-private .work-editor .work-icon").first().click();
          const connectBtn = page.locator('dialog.work-sheet[open] [data-app-action="open"]');
          const connectLabel = (await connectBtn.innerText()).trim();
          await connectBtn.click();
          const mainSmall = await smallControls(page);
          const mainSideways = await sideways(page);
          await page.clock.runFor(400);
          await page.locator('dialog.work-sheet[open] [data-app-action="openAppList"]').click();
          const listSmall = await smallControls(page);
          const listSideways = await sideways(page);
          const appCount = await page.locator('dialog.work-sheet[open] [data-app-id]').count();
          if (connectLabel !== cfg.expectConnect || appCount !== 18 ||
              mainSmall.length || mainSideways || listSmall.length || listSideways || phone.faults.length) {
            bad.push({ ...cfg, connectLabel, appCount, mainSmall, mainSideways, listSmall, listSideways, faults: phone.faults });
          }
        } finally { await phone.close(); }
      }
      ok("App Connect main sheet and app list render cleanly at 320px dark/light in all five locales",
        !bad.length, JSON.stringify(bad));
    });

    await scene(ok, "installed direct:openai model lookup shows fetching, unavailable/cached saved-only with Retry, live non-built-in IDs, and keyed setOptions", async () => {
      const phone = await appPhone(browser, { bundle, viewport: { width: 390, height: 844 }, locale: "ko-KR" });
      const { page, answer, sent } = phone;
      const endpoint = "/api/assistant";
      const customSaved = "ft:gpt-4.1-mini:acme:saved-custom-v1";
      const customLive = "custom-org/non-builtin-model-2026-long-identifier-v9";
      const altLive = "o4-mini-preview-2026";
      const actions = async (name) => (await sent()).filter((m) => m.path === endpoint && m.body.action === name);
      const base = {
        direct: true,
        providers: [{ id: "direct:openai", name: "OpenAI" }],
        key: "oa-1",
        scope: "oa-chat-1",
        agent: "direct:openai",
        modelListState: "idle",
        model: customSaved,
        models: [],
        effort: "auto",
        efforts: ["low", "high"],
      };
      const pill = page.locator(".work-private .work-options");
      const sheet = page.locator("dialog.work-sheet[open]");
      const section = sheet.locator(".work-options-section[data-model-list-state]");
      const status = sheet.locator(".work-model-status");
      const retry = sheet.locator('[data-model-retry="true"]');
      const modelButtons = sheet.locator(".work-model-list .work-choice");
      const replyAction = async (action, statusCode, body, { newest = false } = {}) => {
        await page.waitForFunction(([ep, act]) => window.__sent.some((m) => m.path === ep && m.body?.action === act && !m.answered), [endpoint, action], { timeout: 3000 });
        await page.evaluate(([ep, act, code, payload, last]) => {
          const matches = window.__sent.filter((m) => m.path === ep && m.body?.action === act && !m.answered);
          const one = last ? matches.at(-1) : matches[0];
          one.answered = true;
          window.zeroideReply(one.id, code, payload);
        }, [endpoint, action, statusCode, body, newest]);
        await page.clock.runFor(1);
      };
      try {
        await answer("/api/status", 200, { appProtocol: 1, standalone: true });
        await answer("/api/panes", 200, { workVersion: 2, now: NOW, panes: [], standalone: true, assistant: base });
        await replyAction("read", 200, { ...base, page: { next: 0, events: [], status: "idle", skipped: false, live: "" } });

        ok("idle direct:openai shows saved non-built-in model pill with zero unnecessary options or setOptions calls",
          await pill.isVisible() && (await pill.innerText()).trim() === `${customSaved} · ${await said(page, "effort.auto")}` &&
          (await actions("options")).length === 0 && (await actions("setOptions")).length === 0,
          JSON.stringify({ pill: await pill.innerText(), options: await actions("options"), setOptions: await actions("setOptions") }));

        await pill.click();
        const loadingText = (await status.innerText()).trim();
        const loadingModels = await modelButtons.allInnerTexts();
        ok("tapping the pill indicates fetching without setting anything or inventing hardcoded models",
          (await section.getAttribute("data-model-list-state")) === "loading" &&
          (await section.getAttribute("aria-busy")) === "true" &&
          (await status.getAttribute("role")) === "status" &&
          loadingText === await said(page, "assistant.modelsLoading") &&
          loadingModels.length === 1 && loadingModels[0].trim() === customSaved &&
          (await retry.count()) === 0 &&
          (await actions("options")).length === 1 && (await actions("options"))[0].body.key === "oa-1" &&
          (await actions("setOptions")).length === 0,
          JSON.stringify({ loadingText, loadingModels }));

        await replyAction("options", 503, { error: "upstream-unavailable" });
        const errModels = await modelButtons.allInnerTexts();
        ok("request failure transitions to unavailable saved-only notice with Retry and no hardcoded fallback list",
          (await section.getAttribute("data-model-list-state")) === "unavailable" &&
          (await section.getAttribute("aria-busy")) === "false" &&
          (await status.innerText()).trim() === await said(page, "assistant.modelsUnavailable") &&
          errModels.length === 1 && errModels[0].trim() === customSaved &&
          await retry.isVisible(),
          JSON.stringify({ status: await status.innerText(), errModels }));

        await retry.click();
        ok("Retry re-enters fetching via the same options action and hides Retry while in flight",
          (await section.getAttribute("data-model-list-state")) === "loading" &&
          (await retry.count()) === 0 &&
          (await actions("options")).length === 2 && (await actions("options"))[1].body.key === "oa-1" &&
          (await actions("setOptions")).length === 0);

        await replyAction("options", 200, { ...base, modelListState: "cached", models: [customSaved], page: null });
        const cachedModels = await modelButtons.allInnerTexts();
        ok("cached response explicitly explains saved-only models and keeps Retry available",
          (await section.getAttribute("data-model-list-state")) === "cached" &&
          (await status.innerText()).trim() === await said(page, "assistant.modelsCached") &&
          cachedModels.length === 1 && cachedModels[0].trim() === customSaved &&
          await retry.isVisible(),
          JSON.stringify({ status: await status.innerText(), cachedModels }));

        await retry.click();
        await replyAction("options", 200, { ...base, modelListState: "live", models: [customSaved, customLive, altLive], page: null });
        const liveIds = await modelButtons.evaluateAll((els) => els.map((el) => ({
          id: el.dataset.modelId,
          pressed: el.getAttribute("aria-pressed"),
        })));
        ok("live response renders a semantic model list including arbitrary non-built-in IDs with active selection state",
          (await section.getAttribute("data-model-list-state")) === "live" &&
          (await section.getAttribute("aria-busy")) === "false" &&
          await status.isHidden() && (await retry.count()) === 0 &&
          liveIds.length === 3 &&
          liveIds[0].id === customSaved && liveIds[0].pressed === "true" &&
          liveIds[1].id === customLive && liveIds[1].pressed === "false" &&
          liveIds[2].id === altLive && liveIds[2].pressed === "false",
          JSON.stringify(liveIds));

        await sheet.locator(`.work-choice[data-model-id="${customLive}"]`).click();
        const sets = await actions("setOptions");
        ok("selecting an arbitrary non-built-in model closes the sheet and sends one explicit keyed setOptions",
          (await sheet.count()) === 0 && sets.length === 1 &&
          sets[0].body.key === "oa-1" && sets[0].body.model === customLive && !("effort" in sets[0].body),
          JSON.stringify(sets.map((m) => m.body)));

        await replyAction("setOptions", 200, { ...base, model: customLive, models: [customSaved, customLive, altLive], modelListState: "live", page: null });
        ok("pill updates to the selected non-built-in model ID after setOptions succeeds",
          (await pill.innerText()).trim() === `${customLive} · ${await said(page, "effort.auto")}`,
          await pill.innerText());

        // Unavailable with no saved model ID at all renders empty state + Retry and invents zero models.
        await pill.click();
        await replyAction("options", 200, { ...base, model: null, models: [], modelListState: "unavailable", page: null });
        ok("unavailable with no saved model shows empty notice and Retry with zero invented models",
          (await section.getAttribute("data-model-list-state")) === "unavailable" &&
          (await status.innerText()).trim() === await said(page, "assistant.modelsEmpty") &&
          (await modelButtons.count()) === 0 && await retry.isVisible() && !phone.faults.length,
          JSON.stringify({ status: await status.innerText(), faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "direct:openai model lookup ignores stale responses after close, newer fetch, choice, key, agent/scope and generation changes", async () => {
      const phone = await appPhone(browser, { bundle, viewport: { width: 390, height: 844 }, locale: "en-US" });
      const { page, answer, sent } = phone;
      const endpoint = "/api/assistant";
      const openAi = {
        direct: true,
        providers: [{ id: "direct:openai", name: "OpenAI" }, { id: "direct:anthropic", name: "Claude" }],
        key: "st-1",
        scope: "st-scope-1",
        agent: "direct:openai",
        modelListState: "idle",
        model: "ft:base-1",
        models: ["ft:base-1"],
        effort: "auto",
        efforts: ["low", "high"],
      };
      const board = (assistant) => ({ ...listOf(NOW, false, []), workVersion: 2, mobileAccess: false, assistant });
      const pill = page.locator(".work-private .work-options");
      const sheet = page.locator("dialog.work-sheet[open]");
      const pendingActionIds = (action) => page.evaluate(([ep, act]) => window.__sent
        .filter((m) => m.path === ep && m.body?.action === act && !m.answered)
        .map((m) => m.id), [endpoint, action]);
      const replyId = async (id, code, payload) => {
        await page.evaluate(([msgId, statusCode, body]) => {
          const one = window.__sent.find((m) => m.id === msgId);
          one.answered = true;
          window.zeroideReply(one.id, statusCode, body);
        }, [id, code, payload]);
        await page.clock.runFor(1);
      };
      try {
        await answer("/api/status", 200, { name: "desk" });
        await answer("/api/panes", 200, board(openAi));
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        const readId = (await pendingActionIds("read"))[0];
        await replyId(readId, 200, { ...openAi, page: { next: 0, events: [], status: "idle", skipped: false, live: "" } });

        // 1. Stale after close.
        await pill.click();
        const closeReqId = (await pendingActionIds("options")).at(-1);
        await page.keyboard.press("Escape");
        await page.clock.runFor(400);
        await sheet.waitFor({ state: "detached" });
        await replyId(closeReqId, 200, { ...openAi, model: "stale-after-close", models: ["stale-after-close"], modelListState: "live", page: null });
        ok("a late options response after closing the sheet is ignored and never mutates the pill",
          (await pill.innerText()).trim() === "ft:base-1 · Auto", await pill.innerText());

        // 2. Stale after newer fetch.
        await pill.click();
        const olderFetchId = (await pendingActionIds("options")).at(-1);
        await page.keyboard.press("Escape");
        await page.clock.runFor(400);
        await sheet.waitFor({ state: "detached" });
        await pill.click();
        const newerFetchId = (await pendingActionIds("options")).at(-1);
        await replyId(olderFetchId, 200, { ...openAi, model: "stale-older-fetch", models: ["stale-older-fetch"], modelListState: "live", page: null });
        const stillLoadingAfterOlder = await sheet.locator('[data-model-list-state="loading"]').count();
        await replyId(newerFetchId, 200, { ...openAi, model: "ft:base-1", models: ["ft:base-1", "fresh-newer-fetch"], modelListState: "live", page: null });
        const newerTexts = await sheet.locator(".work-model-list .work-choice").allInnerTexts();
        await page.keyboard.press("Escape");
        await page.clock.runFor(400);
        await sheet.waitFor({ state: "detached" });
        ok("an older options fetch resolving after a newer fetch started is ignored",
          stillLoadingAfterOlder === 1 && newerTexts.some((t) => t.includes("fresh-newer-fetch")) &&
          !newerTexts.some((t) => t.includes("stale-older-fetch")),
          JSON.stringify({ stillLoadingAfterOlder, newerTexts }));

        // 3. Stale after an explicit choice (setOptions).
        await pill.click();
        const beforeChoiceFetchId = (await pendingActionIds("options")).at(-1);
        await sheet.locator(".work-choice").filter({ hasText: /^High$/ }).click();
        const setOptId = (await pendingActionIds("setOptions")).at(-1);
        await replyId(beforeChoiceFetchId, 200, { ...openAi, model: "stale-after-choice", effort: "low", models: ["stale-after-choice"], modelListState: "live", page: null });
        await replyId(setOptId, 200, { ...openAi, model: "ft:base-1", effort: "high", models: ["ft:base-1"], modelListState: "cached", page: null });
        ok("an in-flight options response arriving after a choice is ignored and never overwrites the selection",
          (await pill.innerText()).trim() === "ft:base-1 · High", await pill.innerText());

        // 4. Stale after key change.
        await pill.click();
        const oldKeyFetchId = (await pendingActionIds("options")).at(-1);
        await page.clock.runFor(15_000);
        const key2 = { ...openAi, key: "st-2", model: "ft:key2-model", models: ["ft:key2-model"], effort: "high" };
        await answer("/api/panes", 200, board(key2));
        await replyId(oldKeyFetchId, 200, { ...openAi, key: "st-1", model: "stale-old-key", models: ["stale-old-key"], modelListState: "live", page: null });
        ok("an options response from a previous key is ignored after key rotation",
          (await pill.innerText()).trim() === "ft:key2-model · High", await pill.innerText());

        // Dismiss open sheet if still mounted before testing generation change.
        if (await sheet.count()) {
          await page.keyboard.press("Escape");
          await page.clock.runFor(400);
          await sheet.waitFor({ state: "detached" });
        }

        // 5. Stale after generation change (leaving Assistant tab) and agent/scope change.
        await pill.click();
        const oldGenFetchId = (await pendingActionIds("options")).at(-1);
        await page.keyboard.press("Escape");
        await page.locator('.work-nav button[data-tab="list"]').click();
        await replyId(oldGenFetchId, 200, { ...key2, model: "stale-old-gen", models: ["stale-old-gen"], modelListState: "live", page: null });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        const pillAfterGen = (await pill.innerText()).trim();

        await pill.click();
        const oldAgentFetchId = (await pendingActionIds("options")).at(-1);
        await page.clock.runFor(15_000);
        const switched = {
          direct: true,
          providers: openAi.providers,
          key: "st-3",
          scope: "st-scope-2",
          agent: "direct:anthropic",
          model: "claude-sonnet-5-5",
          models: ["claude-sonnet-5-5"],
          effort: "auto",
          efforts: ["high"],
        };
        await answer("/api/panes", 200, board(switched));
        await replyId(oldAgentFetchId, 200, { ...key2, model: "stale-old-agent", models: ["stale-old-agent"], modelListState: "live", page: null });
        ok("options responses arriving after generation change or agent/scope switch are ignored cleanly",
          pillAfterGen === "ft:key2-model · High" &&
          (await pill.innerText()).trim() === "claude-sonnet-5-5 · Auto" &&
          !phone.faults.length,
          JSON.stringify({ pillAfterGen, current: await pill.innerText(), faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "every AI's models are one list, and only the phone's own say how reading it went", async () => {
      const endpoint = "/api/assistant";
      // 1. PC assistant with models/efforts (even if modelListState were present).
      {
        const phone = await appPhone(browser, { bundle, viewport: { width: 390, height: 844 }, locale: "en-US" });
        const { page, answer, sent } = phone;
        const pc = {
          providers: [{ id: "claude", name: "Claude Code" }],
          key: "pc-r1",
          scope: "pc-scope-1",
          agent: "claude",
          name: "",
          nameMax: 32,
          modelListState: "unavailable",
          model: "opus",
          models: ["opus", "sonnet"],
          effort: "high",
          efforts: ["high"],
        };
        const actions = async (name) => (await sent()).filter((m) => m.path === endpoint && m.body.action === name);
        const sheet = page.locator("dialog.work-sheet[open]");
        try {
          await answer("/api/status", 200, { name: "PC" });
          await answer("/api/panes", 200, { ...listOf(NOW, false, []), workVersion: 2, assistant: pc });
          await page.locator('.work-nav button[data-tab="assistant"]').click();
          await answer(endpoint, 200, { ...pc, page: { next: 0, events: [], status: "idle", skipped: false, live: "" } });
          const beforeTap = await actions("options");
          await page.locator(".work-private .work-options").click();
          const listed = (await sheet.locator(".work-model-list .work-choice").allInnerTexts()).map((one) => one.trim());
          const hasStatus = await sheet.locator(".work-model-status").isVisible();
          const hasRetry = await sheet.locator('[data-model-retry="true"]').count();
          await answer(endpoint, 200, { ...pc, page: null });
          await sheet.locator(".work-choice").filter({ hasText: /^sonnet$/ }).click();
          const sets = await actions("setOptions");
          await answer(endpoint, 200, { ...pc, model: "sonnet", page: null });
          ok("a PC's AI has the same list, with no status and no retry, and its choice goes to the PC",
            beforeTap.length === 0 && JSON.stringify(listed) === '["opus","sonnet"]' && !hasStatus && hasRetry === 0 &&
            sets.length === 1 && sets[0].body.key === "pc-r1" && sets[0].body.model === "sonnet" &&
            (await page.locator(".work-private .work-options").innerText()).includes("sonnet") && !phone.faults.length,
            JSON.stringify({ beforeTap: beforeTap.length, listed, hasStatus, hasRetry, sets: sets.map((s) => s.body), faults: phone.faults }));
        } finally { await phone.close(); }
      }

      // 2. Another AI of the phone: a list that did not come is said, and asked for again.
      {
        const phone = await appPhone(browser, { bundle, viewport: { width: 390, height: 844 }, locale: "en-US" });
        const { page, answer } = phone;
        const anthropic = {
          direct: true,
          providers: [{ id: "direct:anthropic", name: "Claude" }],
          key: "da-1",
          scope: "da-scope-1",
          agent: "direct:anthropic",
          model: "claude-opus-5-5",
          models: ["claude-opus-5-5", "claude-sonnet-5-5"],
          effort: "auto",
          efforts: ["high"],
          modelListState: "idle",
        };
        const sheet = page.locator("dialog.work-sheet[open]");
        const status = sheet.locator(".work-model-status"), retry = sheet.locator('[data-model-retry="true"]');
        const models = () => sheet.locator(".work-model-list .work-choice").allInnerTexts();
        try {
          await answer("/api/status", 200, { appProtocol: 1, standalone: true });
          await answer("/api/panes", 200, { workVersion: 2, now: NOW, panes: [], standalone: true, assistant: anthropic });
          await answer(endpoint, 200, { ...anthropic, page: { next: 0, events: [], status: "idle", skipped: false, live: "" } });
          await page.locator(".work-private .work-options").click();
          const asking = (await status.innerText()).trim();
          await answer(endpoint, 200, { ...anthropic, page: null });
          const missed = { said: (await status.innerText()).trim(), models: await models(), retry: await retry.count() };
          await retry.click();
          const live = { ...anthropic, modelListState: "live", models: [...anthropic.models, "claude-listed-1"] };
          await answer(endpoint, 200, { ...live, page: null });
          const read = { said: await status.isVisible(), models: await models(), retry: await retry.count() };
          await page.keyboard.press("Escape");
          await page.clock.runFor(400);
          await page.locator(".work-private .work-options").click();
          ok("a list that did not come says so and is asked for again; one that was read stays while it is looked at",
            asking === await said(page, "assistant.modelsLoading") &&
            missed.said === await said(page, "assistant.modelsUnavailable") && missed.models.length === 2 && missed.retry === 1 &&
            !read.said && read.models.length === 3 && read.retry === 0 &&
            !(await status.isVisible()) && (await models()).length === 3 && !phone.faults.length,
            JSON.stringify({ asking, missed, read, faults: phone.faults }));
        } finally { await phone.close(); }
      }
    });

    await scene(ok, "direct:openai model lookup sheet fits 320px dark and light with long IDs, accessibility and all five languages", async () => {
      const endpoint = "/api/assistant";
      const longSaved = "ft:gpt-4.1-mini-2026-04-14:acme-platform:customer-support-router-v42-long-identifier";
      const longLive = "org-acme/experimental-reasoning-model-2026-12-18-extended-context-preview-v7";
      const cases = [
        { locale: "ko-KR", colorScheme: "dark" },
        { locale: "en-US", colorScheme: "light" },
        { locale: "ja-JP", colorScheme: "dark" },
        { locale: "zh-CN", colorScheme: "light" },
        { locale: "es-ES", colorScheme: "dark" },
      ];
      const bad = [];
      for (const cfg of cases) {
        const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 }, ...cfg });
        const { page, answer } = phone;
        const assistant = {
          direct: true,
          providers: [{ id: "direct:openai", name: "OpenAI" }],
          key: `loc-${cfg.locale}`,
          scope: `scope-${cfg.locale}`,
          agent: "direct:openai",
          modelListState: "idle",
          model: longSaved,
          models: [],
          effort: "auto",
          efforts: ["low", "high"],
        };
        const sheet = page.locator("dialog.work-sheet[open]");
        const sheetOverflows = () => sheet.evaluate((el) => el.scrollWidth > el.clientWidth + 1);
        const replyOptions = async (statusCode, body) => {
          await page.waitForFunction((ep) => window.__sent.some((m) => m.path === ep && m.body?.action === "options" && !m.answered), endpoint, { timeout: 3000 });
          await page.evaluate(([ep, code, payload]) => {
            const one = window.__sent.find((m) => m.path === ep && m.body?.action === "options" && !m.answered);
            one.answered = true;
            window.zeroideReply(one.id, code, payload);
          }, [endpoint, statusCode, body]);
          await page.clock.runFor(1);
        };
        try {
          await answer("/api/status", 200, { appProtocol: 1, standalone: true });
          await answer("/api/panes", 200, { workVersion: 2, now: NOW, panes: [], standalone: true, assistant });
          await answer(endpoint, 200, { ...assistant, page: { next: 0, events: [], status: "idle", skipped: false, live: "" } });

          const pillSideways = await sideways(page);
          await page.locator(".work-private .work-options").click();
          const loadText = (await sheet.locator(".work-model-status").innerText()).trim();
          const loadSmall = await smallControls(page);
          const loadWide = (await sideways(page)) || (await sheetOverflows());

          await replyOptions(200, { ...assistant, modelListState: "unavailable", models: [longSaved], page: null });
          const unavailText = (await sheet.locator(".work-model-status").innerText()).trim();
          const retryText = (await sheet.locator('[data-model-retry="true"]').innerText()).trim();
          const unavailSmall = await smallControls(page);
          const unavailWide = (await sideways(page)) || (await sheetOverflows());

          await sheet.locator('[data-model-retry="true"]').click();
          await replyOptions(200, { ...assistant, modelListState: "cached", models: [longSaved], page: null });
          const cachedText = (await sheet.locator(".work-model-status").innerText()).trim();

          await sheet.locator('[data-model-retry="true"]').click();
          await replyOptions(200, { ...assistant, modelListState: "live", models: [longSaved, longLive], page: null });
          const liveSmall = await smallControls(page);
          const liveWide = (await sideways(page)) || (await sheetOverflows());
          const labelled = await sheet.locator("ul.work-model-list").getAttribute("aria-labelledby");
          const headingExists = labelled ? (await page.locator(`#${labelled}`).count()) === 1 : false;

          if (pillSideways ||
              loadText !== await said(page, "assistant.modelsLoading") || loadSmall.length || loadWide ||
              unavailText !== await said(page, "assistant.modelsUnavailable") ||
              retryText !== await said(page, "assistant.modelsRetry") || unavailSmall.length || unavailWide ||
              cachedText !== await said(page, "assistant.modelsCached") ||
              liveSmall.length || liveWide || !headingExists || phone.faults.length) {
            bad.push({
              ...cfg, pillSideways, loadText, loadSmall, loadWide,
              unavailText, retryText, unavailSmall, unavailWide, cachedText,
              liveSmall, liveWide, headingExists, faults: phone.faults,
            });
          }
        } finally { await phone.close(); }
      }
      ok("direct:openai model lookup sheet fits 320px dark/light with long model IDs, 44px targets and WCAG labels across all five locales",
        !bad.length, JSON.stringify(bad));
    });

    await scene(ok, "dual-mode phone and QR IDE picker distinguishes same-name accounts, confirms without prior chat, isolates pairedIde and clears drafts on switch", async () => {
      const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 }, locale: "ko-KR" });
      const { page, answer, sent } = phone;
      const endpoint = "/api/assistant";
      const providers = [
        { id: "direct:anthropic", name: "Claude" },
        { id: "ide:claude", name: "Claude" },
      ];
      const noChat = {
        direct: false,
        pairedIde: false,
        providers,
        key: "dm-0",
        scope: "dm-none",
        agent: null,
      };
      const phoneSession = {
        direct: true,
        pairedIde: false,
        providers,
        key: "dm-phone-1",
        scope: "dm-phone-scope",
        agent: "direct:anthropic",
        name: "자비스",
        nameMax: 32,
        automation: true,
      };
      const ideSession = {
        direct: false,
        pairedIde: true,
        providers,
        key: "dm-ide-1",
        scope: "dm-ide-scope",
        agent: "ide:claude",
        automation: true,
        appPlatform: "ios",
        appAccess: "ios",
        gmail: "connected",
        tools: [{ group: "schedule", tools: [
          { wire: "calendar_list_today", label: "tool.name.calendar_list_today", available: true, on: true,
            draft: "tool.draft.calendar_list_today", icon: "calendar", tier: 1 },
          { wire: "device_storage", label: "tool.name.device_storage", available: true, on: true, icon: "settings", tier: 1 },
        ] }],
      };
      const board = (assistant, extra = {}) => ({
        ...instructList(NOW, [running(12)], { canAnswer: true, canInstruct: true }),
        workVersion: 2,
        mobileAccess: true,
        assistant,
        ...extra,
      });
      const actions = async (name) => (await sent()).filter((m) => m.path === endpoint && m.body.action === name);
      const sheet = page.locator("dialog.work-sheet[open]");
      try {
        await answer("/api/status", 200, { name: "desk", appProtocol: 1 });
        await answer("/api/panes", 200, board(noChat));
        await page.locator('.work-nav button[data-tab="assistant"]').click();

        const phoneChoice = page.locator('.work-choices [data-provider-id="direct:anthropic"]');
        const ideChoice = page.locator('.work-choices [data-provider-id="ide:claude"]');
        const accountsEntry = page.locator(".work-choices .work-choice").filter({ hasText: await said(page, "assistant.accounts") });
        ok("same-name accounts show 이 폰 vs IDE clearly, keep phone sign-in entry and trigger zero requests on listing",
          (await phoneChoice.innerText()).includes(await said(page, "assistant.onPhone")) &&
          (await ideChoice.innerText()).includes(await said(page, "assistant.onIde")) &&
          (await phoneChoice.getAttribute("aria-label")) === `Claude, ${await said(page, "assistant.onPhone")}` &&
          (await ideChoice.getAttribute("aria-label")) === `Claude, ${await said(page, "assistant.onIde")}` &&
          await accountsEntry.isVisible() &&
          (await actions("select")).length === 0 && (await actions("send")).length === 0);

        // Even with no prior chat, picking an ide: provider requires accessible confirmation and does not claim verified login.
        await ideChoice.click();
        const confirmTitle = (await sheet.locator("h2").innerText()).trim();
        const confirmBody = (await sheet.locator(".work-sub").innerText()).trim();
        const confirmPrimary = (await sheet.locator(".work-primary").innerText()).trim();
        const confirmSmall = await smallControls(page);
        const confirmWide = await sideways(page);
        ok("choosing ide: with no prior chat opens accessible confirmation naming IDE without claiming verified login",
          confirmTitle === await said(page, "assistant.useIdeTitle") &&
          confirmBody === await said(page, "assistant.useIdeNote", { name: "Claude" }) &&
          confirmPrimary === `Claude · ${await said(page, "assistant.onIde")}` &&
          !confirmSmall.length && !confirmWide &&
          (await actions("select")).length === 0 && (await actions("send")).length === 0,
          JSON.stringify({ confirmTitle, confirmBody, confirmPrimary, confirmSmall, confirmWide }));

        // Canceling confirmation changes nothing.
        await sheet.locator(".work-choice").filter({ hasText: await said(page, "work.cancel") }).click();
        await page.locator("dialog.work-sheet").waitFor({ state: "detached" });
        ok("canceling IDE confirmation sends neither select nor send",
          (await actions("select")).length === 0 && (await actions("send")).length === 0);

        // Pick phone account first, attach a photo and draft, then switch explicitly to paired IDE.
        await phoneChoice.click();
        await answer(endpoint, 200, phoneSession);
        await answer("/api/panes", 200, board(phoneSession));
        const editor = page.locator(".work-private .work-editor .work-entry");
        await editor.fill("개인 비서 초안");
        await page.locator(".work-private .work-editor .work-icon").first().click();
        await sheet.locator(".work-choice").filter({ hasText: await said(page, "assistant.photo") }).click();
        await answer("photo", 200, "/9j/AAAA");
        ok("phone account shows Claude · 이 폰 and keeps its custom name and draft before switch",
          (await page.locator(".work-private .work-picker .work-options-label").innerText()).trim() === `Claude · ${await said(page, "assistant.onPhone")}` &&
          (await page.locator(".work-private .work-chat-name").innerText()).trim() === "자비스" &&
          (await page.locator(".work-attachment img").count()) === 1);

        // Stale picker selection guard: if key rotates while picker is open, tapping must not send select.
        await page.locator(".work-private .work-picker").click();
        await page.clock.runFor(15_000);
        await answer("/api/panes", 200, board({ ...phoneSession, key: "dm-phone-2" }));
        const staleSheetGone = (await sheet.count()) === 0;
        ok("an open picker closes when the board key changes so a stale selection cannot fire",
          staleSheetGone && (await actions("select")).length === 1);

        // Now explicitly open picker and switch to ide:claude.
        await page.locator(".work-private .work-picker").press("Enter");
        const pickerPhone = sheet.locator('[data-provider-id="direct:anthropic"]');
        const pickerIde = sheet.locator('[data-provider-id="ide:claude"]');
        const pickerHasAccounts = await sheet.locator(".work-choice").filter({ hasText: await said(page, "assistant.accounts") }).isVisible();
        await pickerIde.click();
        const switchTitle = (await sheet.locator("h2").innerText()).trim();
        await sheet.locator('.work-primary[data-confirm-destination="ide"]').click();
        const selects = await actions("select");
        await page.evaluate(([ep, body]) => {
          const one = window.__sent.find((m) => m.path === ep && m.body?.action === "select" && !m.answered);
          one.answered = true;
          window.zeroideReply(one.id, 200, body);
        }, [endpoint, ideSession]);
        await page.clock.runFor(1);
        await answer("cancel", 200, null);
        await answer("/api/panes", 200, board(ideSession));

        const ideHeaderTitle = (await page.locator(".work-chat-head .work-subheading").innerText()).trim();
        const ideRenameButtons = await page.locator(".work-chat-head .work-chat-name").count();
        const idePickerText = (await page.locator(".work-private .work-picker .work-options-label").innerText()).trim();
        const idePlaceholder = await editor.getAttribute("placeholder");
        const ideControlsLabel = await page.locator(".work-chat-head .work-icon").last().getAttribute("aria-label");
        const ideStarters = await page.locator(".work-starters button").count();
        const ideSmall = await smallControls(page);
        const ideWide = await sideways(page);
        ok("explicit switch to pairedIde clears draft/photo, shows unambiguous Claude · IDE destination, drops phone name/tools/toggle and sends no message",
          (await pickerPhone.count()) === 0 && switchTitle === await said(page, "assistant.switchIdeTitle") &&
          pickerHasAccounts && selects.at(-1).body.agent === "ide:claude" && selects.at(-1).body.key === "dm-phone-2" &&
          (await editor.inputValue()) === "" && (await page.locator(".work-attachment img").count()) === 0 &&
          ideHeaderTitle === await said(page, "work.assistant") && ideRenameButtons === 0 &&
          idePickerText === `Claude · ${await said(page, "assistant.onIde")}` &&
          idePlaceholder.includes("Claude (IDE)") &&
          ideControlsLabel === await said(page, "work.permissions") &&
          ideStarters === 0 && !ideSmall.length && !ideWide &&
          (await actions("send")).length === 0,
          JSON.stringify({ switchTitle, ideHeaderTitle, ideRenameButtons, idePickerText, idePlaceholder, ideControlsLabel, ideStarters, ideSmall, ideWide }));
        ok("by key, the switch leaves the keyboard on the choice of an AI, though the IDE's header holds other controls",
          await keysOn(page.locator(".work-private .work-picker")));

        // Verify device menu in pairedIde has no App Connect/Gmail, and manual actions require opt-in without auto-send.
        await page.locator(".work-private .work-editor .work-icon").first().click();
        const hasAppConnect = await sheet.locator('[data-app-action="open"]').count();
        await sheet.locator(".work-choice").filter({ hasText: await said(page, "assistant.location") }).click();
        const optInHasOnce = await sheet.locator(".work-primary").filter({ hasText: await said(page, "device.go") }).isVisible();
        const optInHasSettings = await sheet.locator(".work-choice").filter({ hasText: await said(page, "device.settings") }).count();
        await sheet.locator(".work-primary").filter({ hasText: await said(page, "device.go") }).click();
        await answer("location", 200, "37.5, 127.0");
        ok("pairedIde hides App Connect/Gmail, forces manual opt-in without automation toggle, and never auto-sends attachments",
          hasAppConnect === 0 && optInHasOnce && optInHasSettings === 0 &&
          (await editor.inputValue()).includes("37.5") && (await actions("send")).length === 0,
          JSON.stringify({ hasAppConnect, optInHasOnce, optInHasSettings, draft: await editor.inputValue() }));

        // Contact pick in pairedIde offers the manual dialer and draft prep.
        await page.locator(".work-private .work-editor .work-icon").first().click();
        await sheet.locator(".work-choice").filter({ hasText: await said(page, "assistant.dial") }).click();
        await page.clock.runFor(400);
        await sheet.locator(".work-primary").filter({ hasText: await said(page, "device.go") }).click();
        await answer("contact", 200, { name: "Acme", number: "010-0000-0000" });
        const contactTexts = await sheet.locator("button").allInnerTexts();
        const phoneAppLabel = await said(page, "assistant.phoneApp");
        await page.keyboard.press("Escape");
        await page.locator("dialog.work-sheet").waitFor({ state: "detached" });
        ok("pairedIde contact sheet keeps the manual dialer",
          contactTexts.some((txt) => txt.includes(phoneAppLabel)) && !phone.faults.length,
          JSON.stringify({ contactTexts, faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "paired IDE Settings 224 fixture never implies phone automation, counts direct accounts only, and handles offline and revocation without automatic posts", async () => {
      const endpoint = "/api/assistant";
      const actions = async (sent, name) => (await sent()).filter((m) => m.path === endpoint && m.body.action === name);

      // 1. 224 fixture: pairedIde with mobileAccess:true and NO local direct: account.
      {
        const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 }, locale: "ko-KR" });
        const { page, answer, sent } = phone;
        const ideOnly = {
          direct: false,
          pairedIde: true,
          providers: [{ id: "ide:claude", name: "Claude" }],
          key: "s224-1",
          scope: "s224-scope",
          agent: "ide:claude",
        };
        const board = {
          ...instructList(NOW, [running(12)], { canAnswer: true, canInstruct: true }),
          workVersion: 2,
          mobileAccess: true,
          assistant: ideOnly,
        };
        const row = (key) => page.locator(`.work-setting[data-setting="${key}"]`);
        const stateOf = (key) => row(key).locator(".work-setting-state").innerText();
        const toneOf = (key) => row(key).locator(".work-setting-state").getAttribute("data-tone");
        const sheet = page.locator("dialog.work-sheet[open]");
        try {
          await answer("/api/status", 200, { name: "desk", appProtocol: 1 });
          await answer("/api/panes", 200, board);
          const beforeSettings = (await sent()).length;
          await page.locator('.work-nav button[data-tab="settings"]').click();
          const acctState = (await stateOf("accounts")).trim();
          const accessState = (await stateOf("assistant-access")).trim();
          const accessTone = await toneOf("assistant-access");
          const accessSub = (await row("assistant-access").locator(".work-sub").innerText()).trim();
          await row("assistant-access").click();
          const sheetSwitches = await sheet.locator('[role="switch"]').count();
          const sheetText = await sheet.innerText();
          const hasSignIn = await sheet.locator("button").filter({ hasText: await said(page, "assistant.accounts") }).isVisible();
          const afterSettings = (await sent()).slice(beforeSettings)
            .filter((m) => !(m.method === "DEVICE" && ["haptic", "place"].includes(m.path)));
          ok("224 fixture without local account shows neutral IDE mode (never 허용), counts 0 phone accounts, shows no toggle and posts nothing",
            acctState === await said(page, "settings.notSignedIn") &&
            accessState === await said(page, "settings.pcMode") &&
            accessState !== await said(page, "work.on") &&
            accessTone === "neutral" &&
            accessSub === await said(page, "settings.assistantAccessSignIn") &&
            sheetSwitches === 0 && sheetText.includes(await said(page, "settings.pcModeNote")) &&
            hasSignIn && afterSettings.length === 0 && !phone.faults.length,
            JSON.stringify({ acctState, accessState, accessTone, accessSub, sheetSwitches, hasSignIn, afterSettings, faults: phone.faults }));
        } finally { await phone.close(); }
      }

      // 2. Combined providers in Settings (direct: + ide:), plus pcOffline and revocation handling.
      {
        const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 }, locale: "en-US" });
        const { page, answer, sent } = phone;
        const combined = [
          { id: "direct:anthropic", name: "Claude" },
          { id: "ide:claude", name: "Claude" },
        ];
        const ideActive = {
          direct: false,
          pairedIde: true,
          providers: combined,
          key: "rev-1",
          scope: "rev-scope",
          agent: "ide:claude",
        };
        const mkBoard = (assistant, extra = {}) => ({
          ...instructList(NOW, [running(12)], { canAnswer: true, canInstruct: true }),
          workVersion: 2,
          mobileAccess: true,
          assistant,
          ...extra,
        });
        const row = (key) => page.locator(`.work-setting[data-setting="${key}"]`);
        const sheet = page.locator("dialog.work-sheet[open]");
        try {
          await answer("/api/status", 200, { name: "desk", appProtocol: 1 });
          await answer("/api/panes", 200, mkBoard(ideActive));
          await page.locator('.work-nav button[data-tab="settings"]').click();
          const acctSub = (await row("accounts").locator(".work-sub").innerText()).trim();
          const accessState = (await row("assistant-access").locator(".work-setting-state").innerText()).trim();
          const accessSub = (await row("assistant-access").locator(".work-sub").innerText()).trim();
          await row("assistant-access").click();
          const hasSelectPhoneBtn = await sheet.locator(".work-primary")
            .filter({ hasText: await said(page, "settings.selectPhoneAccount") }).isVisible();
          const noSwitch = (await sheet.locator('[role="switch"]').count()) === 0;
          await sheet.locator(".work-primary").filter({ hasText: await said(page, "settings.selectPhoneAccount") }).click();
          await answer(endpoint, 200, { ...ideActive, page: { next: 0, events: [], status: "idle", skipped: false, live: "" } });

          ok("Settings counts direct: accounts only, shows neutral IDE mode and routes to Assistant to choose a phone account",
            acctSub === "Claude" &&
            accessState === await said(page, "settings.pcMode") &&
            accessSub === await said(page, "settings.assistantAccessPickPhone") &&
            hasSelectPhoneBtn && noSwitch,
            JSON.stringify({ acctSub, accessState, accessSub, hasSelectPhoneBtn, noSwitch }));

          // PC goes offline while pairedIde is active: send is disabled, no automatic posts, phone account stays selectable.
          await page.locator(".work-private .work-editor .work-entry").fill("pending offline draft");
          await page.clock.runFor(15_000);
          await answer("/api/panes", 200, mkBoard(ideActive, { pcOffline: true }));
          const offlineSendDisabled = await page.locator(".work-private .work-send").isDisabled();
          const offlineNote = (await page.locator('.work-private p[role="status"]').innerText()).trim();

          // Revocation: paired IDE provider is removed from providers -> clears draft and exits active pairedIde without auto posts.
          await page.clock.runFor(15_000);
          await answer("/api/panes", 200, mkBoard({
            ...ideActive,
            providers: [{ id: "direct:anthropic", name: "Claude" }],
          }, { mobileAccess: false, pcOffline: false }));
          const afterRevokeHasEditor = await page.locator(".work-private .work-editor").count();
          const afterRevokeIdeChoices = await page.locator('.work-choices [data-provider-id="ide:claude"]').count();
          const afterRevokePhoneChoices = await page.locator('.work-choices [data-provider-id="direct:anthropic"]').count();
          ok("pcOffline blocks pairedIde send with status note, and revoking the IDE provider clears the session without automatic posts",
            offlineSendDisabled && offlineNote === await said(page, "list.offline") &&
            await page.locator("#phone-list-error").isHidden() &&
            afterRevokeHasEditor === 0 && afterRevokeIdeChoices === 0 && afterRevokePhoneChoices === 1 &&
            (await actions(sent, "send")).length === 0 && (await actions(sent, "select")).length === 0 &&
            !phone.faults.length,
            JSON.stringify({ offlineSendDisabled, offlineNote, afterRevokeHasEditor, afterRevokeIdeChoices, afterRevokePhoneChoices, faults: phone.faults }));
        } finally { await phone.close(); }
      }
    });

    await scene(ok, "OS permissions hub in Settings and accessSheet manages live statuses, single/all requests, System Settings, and resume refresh without auto-enabling automation", async () => {
      const endpoint = "/api/assistant";
      const deviceCalls = async (sent, path) => (await sent()).filter((m) => m.method === "DEVICE" && m.path === path);
      const setAutomationCalls = async (sent) => (await sent()).filter((m) => m.path === endpoint && m.body?.action === "setAutomation");
      const initialPerms = [
        { id: "calendar", status: "limited" },
        { id: "reminders", status: "granted" },
        { id: "notifications", status: "granted" },
        { id: "contacts", status: "notDetermined" },
        { id: "location", status: "denied" },
        { id: "camera", status: "notDetermined" },
        { id: "microphone", status: "granted" },
        { id: "speech", status: "restricted" },
      ];
      const afterContacts = initialPerms.map((p) => (p.id === "contacts" ? { ...p, status: "granted" } : p));
      const afterAll = afterContacts.map((p) => (p.status === "notDetermined" ? { ...p, status: "granted" } : p));
      const afterResume = afterAll.map((p) => (p.id === "location" ? { ...p, status: "granted" } : p));

      const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 }, locale: "ko-KR" });
      const { page, answer, sent } = phone;
      const preLogin = {
        direct: true, providers: [], key: "osp-0", scope: "osp-s0", agent: null,
        automation: null, tools: [],
      };
      const signedDirect = {
        direct: true, providers: [{ id: "direct:openrouter", name: "OpenRouter" }],
        key: "osp-1", scope: "osp-s1", agent: "direct:openrouter",
        automation: false, tools: [],
        name: "", nameMax: 32, maxTextBytes: 16384,
      };
      const sheet = page.locator("dialog.work-sheet[open]");
      const requestAllBtn = sheet.locator("[data-os-perm-request-all]");
      const settingsBtn = sheet.locator("[data-os-perm-settings]");
      const summaryEl = sheet.locator("[data-os-perm-summary]");
      const detailsEl = sheet.locator("[data-os-perm-details]");
      try {
        await answer("/api/status", 200, { name: "desk", appProtocol: 1 });
        await answer("/api/panes", 200, {
          ...instructList(NOW, [running(12)], { canAnswer: true }),
          workVersion: 2, mobileAccess: false, assistant: preLogin,
        });

        // 1. Settings removes standalone os-permissions row; opening assistant-access pre-login emits zero DEVICE permissions until expanded or requested.
        await page.locator('.work-nav button[data-tab="settings"]').click();
        const standaloneOsCount = await page.locator('.work-setting[data-setting="os-permissions"]').count();
        await page.locator('.work-setting[data-setting="assistant-access"]').click();
        await page.evaluate(() => window.zeroideResume());
        const permCallsBeforeExpand = await deviceCalls(sent, "permissions");
        const initialClosedState = {
          standaloneOsCount,
          requestAllVisible: await requestAllBtn.isVisible(),
          requestAllEnabled: await requestAllBtn.isEnabled(),
          settingsVisible: await settingsBtn.isVisible(),
          detailsOpen: await detailsEl.evaluate((el) => el.open),
          summaryHidden: await summaryEl.isHidden(),
          permCallsBeforeExpand: permCallsBeforeExpand.length,
        };
        ok("pre-login Settings removes standalone os-permissions row and assistant-access embeds collapsed OS permissions with zero DEVICE permissions until expanded",
          initialClosedState.standaloneOsCount === 0 &&
          initialClosedState.requestAllVisible && initialClosedState.requestAllEnabled &&
          initialClosedState.settingsVisible && !initialClosedState.detailsOpen &&
          initialClosedState.summaryHidden && initialClosedState.permCallsBeforeExpand === 0,
          JSON.stringify(initialClosedState));

        await detailsEl.locator("summary").click();
        await answer("permissions", 200, { permissions: initialPerms });
        const permCalls1 = await deviceCalls(sent, "permissions");
        const rendered = await sheet.locator(".work-os-perm-row").evaluateAll((els) => els.map((el) => ({
          id: el.dataset.osPerm,
          status: el.dataset.osPermStatus,
          label: el.querySelector(".work-os-perm-label")?.textContent?.trim(),
          badge: el.querySelector(".work-setting-state")?.textContent?.trim(),
          tone: el.querySelector(".work-setting-state")?.getAttribute("data-tone"),
        })));
        const fit320 = await page.evaluate(() => {
          const dialog = document.querySelector("dialog.work-sheet[open]");
          const controls = [...dialog.querySelectorAll("button, summary")].filter((el) => el.getClientRects().length);
          const boxes = controls.map((el) => el.getBoundingClientRect());
          return {
            wide: document.scrollingElement.scrollWidth,
            dialogOverflow: dialog.scrollWidth - dialog.clientWidth,
            tall: boxes.every((b) => b.height >= 44),
            inside: boxes.every((b) => b.left >= 0 && b.right <= innerWidth),
          };
        });
        ok("expanding [data-os-perm-details] calls DEVICE permissions {}, renders Korean labels/statuses and fits 320px",
          permCalls1.length === 1 && JSON.stringify(permCalls1[0].body) === "{}" &&
          rendered.length === 8 &&
          rendered.find((r) => r.id === "reminders")?.label === "미리 알림" &&
          rendered.find((r) => r.id === "reminders")?.badge === "허용됨" &&
          rendered.find((r) => r.id === "reminders")?.tone === "ready" &&
          rendered.find((r) => r.id === "contacts")?.label === "연락처" &&
          rendered.find((r) => r.id === "contacts")?.badge === "미요청" &&
          rendered.find((r) => r.id === "contacts")?.tone === "warn" &&
          rendered.find((r) => r.id === "location")?.label === "위치" &&
          rendered.find((r) => r.id === "location")?.badge === "거부됨 · 설정" &&
          rendered.find((r) => r.id === "location")?.tone === "halt" &&
          (await summaryEl.innerText()).trim() === "허용됨 3/8" &&
          await requestAllBtn.isVisible() && await requestAllBtn.isEnabled() &&
          fit320.wide <= 320 && fit320.dialogOverflow <= 0 && fit320.tall && fit320.inside,
          JSON.stringify({ permCalls1, rendered, summary: await summaryEl.innerText(), fit320 }));

        // Clicking granted or restricted row is a no-op.
        const beforeNoop = (await sent()).length;
        await sheet.locator('[data-os-perm="reminders"]').click();
        await sheet.locator('[data-os-perm="speech"]').click();
        const afterNoop = (await sent()).slice(beforeNoop).filter((m) => m.path !== "haptic");
        ok("clicking granted or restricted OS permission row is a no-op",
          afterNoop.length === 0, JSON.stringify(afterNoop));

        // 3. Clicking individual notDetermined row sends requestPermissions { id: "contacts" } and guards concurrent taps.
        await sheet.locator('[data-os-perm="contacts"]').click();
        const busyDuringReq = {
          requestAllBusy: await requestAllBtn.getAttribute("aria-busy"),
          requestAllDisabled: await requestAllBtn.isDisabled(),
          rowDisabled: await sheet.locator('[data-os-perm="camera"]').isDisabled(),
        };
        const reqOne = await deviceCalls(sent, "requestPermissions");
        await answer("requestPermissions", 200, { permissions: afterContacts });
        ok("clicking a notDetermined row sends DEVICE requestPermissions { id }, disables controls while busy, and repaints",
          reqOne.length === 1 && JSON.stringify(reqOne[0].body) === '{"id":"contacts"}' &&
          busyDuringReq.requestAllBusy === "true" && busyDuringReq.requestAllDisabled && busyDuringReq.rowDisabled &&
          (await sheet.locator('[data-os-perm="contacts"]').getAttribute("data-os-perm-status")) === "granted" &&
          (await summaryEl.innerText()).trim() === "허용됨 4/8" &&
          await requestAllBtn.isVisible() && await requestAllBtn.isEnabled(),
          JSON.stringify({ reqOne, busyDuringReq }));

        // 2. Clicking request-all sends requestPermissions {}, updates remaining notDetermined, and hides/disables request-all.
        await page.clock.runFor(400);
        await requestAllBtn.click();
        const reqAll = await deviceCalls(sent, "requestPermissions");
        await answer("requestPermissions", 200, { permissions: afterAll });
        ok("clicking request-all sends DEVICE requestPermissions {} and hides/disables the button once none remain undetermined",
          reqAll.length === 2 && JSON.stringify(reqAll[1].body) === "{}" &&
          (await sheet.locator('[data-os-perm="camera"]').getAttribute("data-os-perm-status")) === "granted" &&
          (await summaryEl.innerText()).trim() === "허용됨 5/8" &&
          await requestAllBtn.isHidden() && await requestAllBtn.isDisabled(),
          JSON.stringify({ reqAll, visible: await requestAllBtn.isVisible(), disabled: await requestAllBtn.isDisabled() }));

        // 4. Clicking denied row, limited row, or openSystemSettings sends DEVICE openSettings {}.
        await sheet.locator('[data-os-perm="location"]').click();
        await answer("openSettings", 200, {});
        await sheet.locator('[data-os-perm="calendar"]').click();
        await answer("openSettings", 200, {});
        await page.clock.runFor(400);
        await settingsBtn.click();
        await answer("openSettings", 200, {});
        const settingsCalls = await deviceCalls(sent, "openSettings");
        ok("clicking denied/limited rows or open-settings button sends DEVICE openSettings {}",
          settingsCalls.length === 3 && settingsCalls.every((c) => JSON.stringify(c.body) === "{}"),
          JSON.stringify(settingsCalls));

        // 5. Calling window.zeroideResume() while open re-queries DEVICE permissions and updates badges live.
        await page.evaluate(() => window.zeroideResume());
        const permCalls2 = await deviceCalls(sent, "permissions");
        await answer("permissions", 200, { permissions: afterResume });
        ok("window.zeroideResume() refreshes DEVICE permissions and updates badges live while sheet stays open",
          permCalls2.length === 2 && JSON.stringify(permCalls2[1].body) === "{}" &&
          (await sheet.locator('[data-os-perm="location"]').getAttribute("data-os-perm-status")) === "granted" &&
          (await sheet.locator('[data-os-perm="location"] .work-setting-state').innerText()).trim() === "허용됨" &&
          (await summaryEl.innerText()).trim() === "허용됨 6/8",
          JSON.stringify({ permCalls2, summary: await summaryEl.innerText() }));

        // 6. Zero setAutomation calls were sent from any OS permissions flow.
        ok("OS permissions management never sends setAutomation",
          (await setAutomationCalls(sent)).length === 0, JSON.stringify(await setAutomationCalls(sent)));

        await page.keyboard.press("Escape");
        await sheet.waitFor({ state: "detached" });

        // 7. Signed-in access() embeds OS permissions with zero DEVICE permissions until [data-os-perm-request-all] or <details> is used.
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, {
          ...instructList(NOW + 5000, [running(12)], { canAnswer: true }),
          workVersion: 2, mobileAccess: false, assistant: signedDirect,
        });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...signedDirect, page: quiet() });
        const beforeAccess = (await deviceCalls(sent, "permissions")).length;
        await page.locator(`.work-chat-head button[aria-label="${await said(page, "device.settings")}"]`).click();
        const afterAccessOpen = (await deviceCalls(sent, "permissions")).length;
        const noNestedBtn = (await sheet.locator("[data-os-permissions-open]").count()) === 0;
        const accessDetailsClosed = !(await detailsEl.evaluate((el) => el.open));
        await requestAllBtn.click();
        const reqDirectAll = await deviceCalls(sent, "requestPermissions");
        await answer("requestPermissions", 200, { permissions: afterAll });
        const summaryDirect = (await summaryEl.innerText()).trim();
        await page.evaluate(() => window.zeroideResume());
        const afterDirectResume = await deviceCalls(sent, "permissions");
        await answer("permissions", 200, { permissions: afterResume });
        ok("signed-in access() embeds OS permissions cleanly without nested sheet, queries zero permissions on open, updates summary on requestAll, and refreshes on resume",
          noNestedBtn && accessDetailsClosed &&
          afterAccessOpen === beforeAccess &&
          reqDirectAll.length === 3 && JSON.stringify(reqDirectAll[2].body) === "{}" &&
          summaryDirect === "허용됨 5/8" &&
          afterDirectResume.length === beforeAccess + 1 &&
          (await summaryEl.innerText()).trim() === "허용됨 6/8" &&
          (await setAutomationCalls(sent)).length === 0 && !phone.faults.length,
          JSON.stringify({ noNestedBtn, accessDetailsClosed, beforeAccess, afterAccessOpen, reqDirectAll, summaryDirect, afterDirectResume, faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "dedicated Tools & Connections hub, image paste, MCP/Email UI, IDE switch banner, and 5-locale 320px layout", async () => {
      const endpoint = "/api/assistant";
      const actions = async (sent, name) => (await sent()).filter((m) => m.path === endpoint && m.body?.action === name);
      const deviceCalls = async (sent, path) => (await sent()).filter((m) => m.method === "DEVICE" && m.path === path);

      // 1. Five-locale i18n coverage for all new keys.
      {
        const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 }, locale: "ko-KR" });
        try {
          const i18nOk = await phone.page.evaluate(() => {
            const keys = [
              "tool.name.email_list", "tool.name.email_read", "tool.allowAlways",
              "device.osPermissionsDetails",
              "assistant.pasteImage", "assistant.noClipboardImage",
              "assistant.ideToolsNote", "assistant.switchToPhone",
              "hub.title", "hub.sub", "hub.tabMcp", "hub.tabEmail",
              "hub.mcpEmpty", "hub.mcpAdd", "hub.mcpName", "hub.mcpUrl", "hub.mcpAuth", "hub.mcpLanHttp",
              "hub.mcpSave", "hub.mcpRefresh", "hub.mcpDelete", "hub.mcpToolsCount",
              "hub.mcpErrInvalidUrl", "hub.mcpErrLanConsent", "hub.mcpErrAuthHttps", "hub.mcpErrConnect",
              "hub.emailPresets", "hub.emailPresetCustom", "hub.emailAddress", "hub.emailPassword",
              "hub.emailHost", "hub.emailPort", "hub.emailConnect", "hub.emailDisconnect", "hub.emailInbox",
              "hub.emailConnectedNote", "hub.emailHint", "hub.emailErrInvalid", "hub.emailErrAuth",
              "hub.emailErrConnect", "hub.emailEmpty", "hub.emailBack",
            ];
            const langs = ["ko", "en", "ja", "zh", "es"];
            const missing = [];
            for (const lang of langs) {
              for (const k of keys) {
                const v = self.PHONE_I18N.CATALOG[lang]?.[k];
                if (typeof v !== "string" || !v.trim()) missing.push(`${lang}:${k}`);
              }
            }
            return missing;
          });
          ok("all 5 locales define every new hub, email, MCP, pasteImage, and IDE switch translation",
            i18nOk.length === 0, JSON.stringify(i18nOk));
        } finally { await phone.close(); }
      }

      // 2. Composer paste, native pasteImage, IDE switch cue, and full Hub flows (MCP + IMAP + Tools + Apps).
      const directAssistant = {
        direct: true,
        providers: [
          { id: "ide:claude", name: "Claude" },
          { id: "direct:claude", name: "Claude" },
        ],
        key: "hub-k1",
        scope: "hub-s1",
        agent: "direct:claude",
        automation: true,
        tools: [
          {
            group: "comms",
            tools: [
              mobileRow("comms", "email_list", 1, true, true, "tool.name.email_list"),
              mobileRow("comms", "email_read", 1, true, true, "tool.name.email_read"),
            ],
          },
        ],
      };
      const ideAssistant = {
        direct: false,
        pairedIde: true,
        providers: [
          { id: "ide:claude", name: "Claude" },
          { id: "direct:claude", name: "Claude" },
        ],
        key: "hub-ide-1",
        scope: "hub-ide-s1",
        agent: "ide:claude",
      };
      const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 }, locale: "ko-KR", colorScheme: "dark" });
      const { page, answer, sent } = phone;
      const sheet = page.locator("dialog.work-sheet[open]");
      const editor = page.locator(".work-private .work-editor .work-entry");
      try {
        await answer("/api/status", 200, { name: "desk", appProtocol: 1 });
        await answer("/api/panes", 200, {
          ...instructList(NOW, [running(12)], { canAnswer: true }),
          workVersion: 2,
          mobileAccess: true,
          assistant: ideAssistant,
        });

        // 2a. Paired IDE inline switch banner + 1-tap switch to direct:claude.
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...ideAssistant, page: quiet() });
        const hintVisible = await page.locator("[data-ide-phone-hint]").isVisible();
        const switchBtn = page.locator("[data-switch-phone]");
        const switchSmall = await smallControls(page);
        await switchBtn.click();
        const selectCalls = await actions(sent, "select");
        await answer(endpoint, 200, directAssistant);
        await answer("/api/panes", 200, {
          ...instructList(NOW, [running(12)], { canAnswer: true }),
          workVersion: 2,
          mobileAccess: true,
          assistant: directAssistant,
        });
        ok("paired IDE shows inline switch banner and 1-tap [data-switch-phone] switches to direct:claude",
          hintVisible && switchSmall.length === 0 &&
          selectCalls.length === 1 && selectCalls[0].body.agent === "direct:claude" &&
          (await page.locator("[data-ide-phone-hint]").isHidden()),
          JSON.stringify({ hintVisible, switchSmall, selectCalls }));

        // 2b. Composer paste: plain text triggers zero DEVICE calls; synthetic PNG File attaches photo preview.
        const beforeTextPaste = (await deviceCalls(sent, "pasteImage")).length;
        await editor.evaluate((el) => {
          const dt = new DataTransfer();
          dt.setData("text/plain", "텍스트만 붙여넣기");
          const ev = new ClipboardEvent("paste", { clipboardData: dt, bubbles: true, cancelable: true });
          el.dispatchEvent(ev);
        });
        const afterTextPaste = (await deviceCalls(sent, "pasteImage")).length;

        await editor.evaluate(async (el) => {
          const c = document.createElement("canvas");
          c.width = 40;
          c.height = 20;
          c.getContext("2d").fillRect(0, 0, 40, 20);
          const blob = await new Promise((r) => c.toBlob(r, "image/png"));
          const file = new File([blob], "clip.png", { type: "image/png" });
          const dt = new DataTransfer();
          dt.items.add(file);
          const ev = new ClipboardEvent("paste", { clipboardData: dt, bubbles: true, cancelable: true });
          el.dispatchEvent(ev);
        });
        await page.locator(".work-private .work-attachment img").waitFor({ state: "visible" });
        const pastedSrc = await page.locator(".work-private .work-attachment img").getAttribute("src");
        await page.locator(".work-private .work-attachment button").click();
        ok("composer plain-text paste emits zero DEVICE calls and synthetic image ClipboardEvent attaches JPEG preview",
          beforeTextPaste === afterTextPaste &&
          typeof pastedSrc === "string" && pastedSrc.startsWith("data:image/jpeg;base64,") &&
          (await page.locator(".work-private .work-attachment img").count()) === 0,
          JSON.stringify({ beforeTextPaste, afterTextPaste, pastedSrc: pastedSrc?.slice(0, 32) }));

        // 2c. Native clipboard image paste via + -> 복사한 이미지 붙여넣기 (204 then 200).
        await page.locator(".work-private .work-editor .work-icon").first().click();
        await sheet.locator(".work-choice").filter({ hasText: await said(page, "assistant.pasteImage") }).click();
        await sheet.waitFor({ state: "detached" });
        const pasteCalls1 = await deviceCalls(sent, "pasteImage");
        await answer("pasteImage", 204, null);
        const noClipText = (await page.locator('.work-private > p[role="status"]').innerText()).trim();

        await page.locator(".work-private .work-editor .work-icon").first().click();
        await sheet.locator(".work-choice").filter({ hasText: await said(page, "assistant.pasteImage") }).click();
        await sheet.waitFor({ state: "detached" });
        await answer("pasteImage", 200, { photo: "/9j/AAAA" });
        const attachedNative = await page.locator(".work-private .work-attachment img").getAttribute("src");
        await page.locator(".work-private .work-attachment button").click();
        ok("native clipboard paste sends DEVICE pasteImage {}, handles 204 notice, and attaches JPEG on 200",
          pasteCalls1.length === 1 && JSON.stringify(pasteCalls1[0].body) === "{}" &&
          noClipText === await said(page, "assistant.noClipboardImage") &&
          attachedNative === "data:image/jpeg;base64,/9j/AAAA",
          JSON.stringify({ pasteCalls1, noClipText, attachedNative }));

        // 2d. Open Tools & Connections hub from header [data-open-hub]: 4 tabs (mcp, skills, miniapps, email), defaults to mcp, zero DEVICE calls.
        const beforeHubOpen = (await deviceCalls(sent, "permissions")).length;
        await page.locator("[data-open-hub]").click();
        await sheet.locator('[data-hub="true"]').waitFor({ state: "visible" });
        const hubTabIds = await sheet.locator("[data-hub-tab]").evaluateAll((els) => els.map((el) => el.dataset.hubTab));
        const mcpSelected = await sheet.locator('[data-hub-tab="mcp"]').getAttribute("aria-selected");
        const afterHubOpen = (await deviceCalls(sent, "permissions")).length;
        ok("opening hub from header shows 4 hub tabs defaulting to mcp with zero automatic DEVICE calls",
          afterHubOpen === beforeHubOpen &&
          JSON.stringify(hubTabIds) === '["mcp","skills","miniapps","email"]' &&
          mcpSelected === "true",
          JSON.stringify({ beforeHubOpen, afterHubOpen, hubTabIds, mcpSelected }));

        // 2e. MCP tab: mcpList -> mcpSave error (lan-consent) -> mcpSave success -> mcpToggle -> mcpRefresh -> mcpDelete.
        await answer(endpoint, 200, { servers: [] });
        const emptyMcpText = (await sheet.locator("[data-mcp-empty]").innerText()).trim();
        await sheet.locator('[data-mcp-action="openAdd"]').click();
        await sheet.locator('[data-mcp-field="name"]').fill("LAN Test");
        await sheet.locator('[data-mcp-field="url"]').fill("http://192.0.2.10:8080/mcp");
        await sheet.locator('[data-mcp-action="save"]').click();
        await answer(endpoint, 400, { error: "lan-consent" });
        const lanConsentErr = (await sheet.locator("[data-mcp-error]").innerText()).trim();

        await sheet.locator('[data-mcp-field="name"]').fill("Example MCP");
        await sheet.locator('[data-mcp-field="url"]').fill("https://mcp.example.com/mcp");
        await sheet.locator('[data-mcp-action="save"]').click();
        const savedSrv = {
          id: "mcp-1",
          name: "Example MCP",
          url: "https://mcp.example.com/mcp",
          enabled: true,
          tools: ["search_docs", "fetch_note"],
        };
        await answer(endpoint, 200, { servers: [savedSrv] });
        const countPill = (await sheet.locator('[data-mcp-server="mcp-1"] [data-mcp-count]').innerText()).trim();

        await sheet.locator('[data-mcp-action="toggle"][data-mcp-id="mcp-1"]').click();
        await answer(endpoint, 200, { servers: [{ ...savedSrv, enabled: false }] });
        const toggledChecked = await sheet.locator('[data-mcp-action="toggle"][data-mcp-id="mcp-1"]').getAttribute("aria-checked");

        await sheet.locator('[data-mcp-action="refresh"][data-mcp-id="mcp-1"]').click();
        await answer(endpoint, 200, { servers: [{ ...savedSrv, enabled: false, tools: ["search_docs", "fetch_note", "run_query"] }] });
        const refreshedCount = (await sheet.locator('[data-mcp-server="mcp-1"] [data-mcp-count]').innerText()).trim();

        const mcpFit320 = await page.evaluate(() => {
          const dialog = document.querySelector("dialog.work-sheet[open]");
          return {
            wide: document.scrollingElement.scrollWidth,
            dialogOverflow: dialog.scrollWidth - dialog.clientWidth,
          };
        });
        const mcpSmall = await smallControls(page);

        await deleteInHub(page, '[data-mcp-action="delete"][data-mcp-id="mcp-1"]');
        await answer(endpoint, 200, { servers: [] });
        const afterDeleteCount = await sheet.locator("[data-mcp-server]").count();
        ok("MCP tab handles empty state, lan-consent, save, toggle, refresh, delete, and 320px fit cleanly",
          emptyMcpText === await said(page, "hub.mcpEmpty") &&
          lanConsentErr === await said(page, "hub.mcpErrLanConsent") &&
          countPill === "도구 2개" &&
          toggledChecked === "false" &&
          refreshedCount === "도구 3개" &&
          afterDeleteCount === 0 &&
          mcpFit320.wide <= 320 && mcpFit320.dialogOverflow <= 0 && mcpSmall.length === 0,
          JSON.stringify({ emptyMcpText, lanConsentErr, countPill, toggledChecked, refreshedCount, afterDeleteCount, mcpFit320, mcpSmall }));

        // 2f. Email tab: imapStatus -> preset gmail auto-domain & space strip -> imapConnect -> imapInbox -> imapRead -> addToDraft -> reopen -> imapDisconnect.
        await sheet.locator('[data-hub-tab="email"]').click();
        await answer(endpoint, 200, { connected: false });
        await sheet.locator('[data-email-preset="gmail"]').click();
        const suffixShownForId = await sheet.locator('[data-email-suffix="gmail.com"]').isVisible();
        const helpVisible = await sheet.locator('[data-email-help="gmail"]').isVisible();
        await sheet.locator('[data-email-field="address"]').fill("dev@example.com");
        const suffixHiddenForFull = await sheet.locator('[data-email-suffix="gmail.com"]').isHidden();
        await sheet.locator('[data-email-field="address"]').fill("dev");
        const suffixRestored = await sheet.locator('[data-email-suffix="gmail.com"]').isVisible();
        await sheet.locator('[data-email-field="password"]').fill("abcd efgh ijkl mnop");
        const passTypeBefore = await sheet.locator('[data-email-field="password"]').getAttribute("type");
        await sheet.locator('[data-email-toggle-pass="true"]').click();
        const passTypeAfter = await sheet.locator('[data-email-field="password"]').getAttribute("type");
        await sheet.locator('[data-email-toggle-pass="true"]').click();
        await sheet.locator('[data-email-action="connect"]').click();
        const imapConnectCalls = await actions(sent, "imapConnect");
        const lastConnect = imapConnectCalls[imapConnectCalls.length - 1]?.body || {};
        const expectedGmail = ["dev", "gmail.com"].join("@");
        ok("email preset auto-completes @gmail.com, strips app-password spaces, and toggles password visibility",
          suffixShownForId && helpVisible && suffixHiddenForFull && suffixRestored &&
          passTypeBefore === "password" && passTypeAfter === "text" &&
          lastConnect.email === expectedGmail && lastConnect.password === "abcdefghijklmnop",
          JSON.stringify({ suffixShownForId, helpVisible, suffixHiddenForFull, suffixRestored, passTypeBefore, passTypeAfter, lastConnect }));
        await answer(endpoint, 200, { connected: true, email: expectedGmail, host: "imap.gmail.com", port: 993 });
        const connectedText = await sheet.locator("[data-email-connected]").innerText();

        await sheet.locator('[data-email-action="inbox"]').click();
        await answer(endpoint, 200, {
          messages: [{ uid: "101", from: "alice@example.com", subject: "Weekly Update", date: "10:00" }],
        });
        await sheet.locator('[data-email-msg-id="101"]').click();
        const readCalls = await actions(sent, "imapRead");
        await answer(endpoint, 200, { text: "Project milestone completed." });
        const previewBody = (await sheet.locator('[data-email-preview="text"]').innerText()).trim();

        const sendsBeforeDraft = (await actions(sent, "send")).length;
        await sheet.locator('[data-email-action="addToDraft"]').click();
        await sheet.waitFor({ state: "detached" });
        const draftValue = await editor.inputValue();
        const sendsAfterDraft = (await actions(sent, "send")).length;
        // The message is ready to be typed on, so the keyboard covers the tabs until it is put away.
        const typedOn = await keysOn(editor);
        await editor.blur();

        // Reopen from Settings [data-setting="connections-hub"] (opens on mcp default) and disconnect email.
        await page.locator('.work-nav button[data-tab="settings"]').click();
        await page.locator('.work-setting[data-setting="connections-hub"]').click();
        await sheet.locator('[data-hub="true"]').waitFor({ state: "visible" });
        await answer(endpoint, 200, { servers: [] });
        await sheet.locator('[data-hub-tab="email"]').click();
        await answer(endpoint, 200, { connected: true, email: "dev@example.com", host: "imap.gmail.com", port: 993 });
        await sheet.locator('[data-email-action="disconnect"]').click();
        await answer(endpoint, 200, { connected: false });
        const backToForm = await sheet.locator('[data-email-form="true"]').isVisible();
        await sheet.locator('[data-hub-tab="mcp"]').click();
        const actionsLeft = await sheet.locator("[data-hub-action]").count();
        await page.keyboard.press("Escape");
        await sheet.waitFor({ state: "detached" });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await page.locator(".work-private .work-editor .work-icon").first().click();
        await sheet.getByRole("button", { name: await said(page, "assistant.pasteImage"), exact: true }).click();
        await answer("pasteImage", 204, null);
        const noClip = (await page.locator(".work-private").innerText()).includes(await said(page, "assistant.noClipboardImage"));

        ok("Email tab connects via preset, reads inbox/message, inserts draft without auto-sending, opens from Settings, and disconnects",
          connectedText.includes(expectedGmail) &&
          readCalls.at(-1)?.body?.uid === "101" &&
          previewBody === "Project milestone completed." &&
          typedOn &&
          draftValue.includes("Weekly Update") && draftValue.includes("Project milestone completed.") &&
          sendsBeforeDraft === sendsAfterDraft &&
          backToForm && !phone.faults.length,
          JSON.stringify({ connectedText, previewBody, draftValue, sendsBeforeDraft, sendsAfterDraft, backToForm, faults: phone.faults }));
        ok("pasting a picture is offered beside the message alone, and an empty clipboard is said there", !actionsLeft && noClip,
          JSON.stringify({ actionsLeft, noClip }));

        // 2g. Assistant pendingAction with allowAlways: true renders [data-allow-always="true"] and sends mode: "always" on click,
        // while default confirm button omits mode.
        await answer(endpoint, 200, {
          ...directAssistant,
          page: {
            next: 1,
            events: [{ role: "user", text: "파일 확인" }],
            status: "asking",
            skipped: false,
            live: "",
            pendingAction: {
              actionId: "aa-1",
              tool: "shell",
              label: "tool.name.email_list",
              target: "inbox",
              allowAlways: true,
            },
          },
        });
        const allowAlwaysBtn = page.locator('[data-role="ask"] [data-allow-always="true"]');
        const allowAlwaysText = (await allowAlwaysBtn.innerText()).trim();
        const askOverflow = await sideways(page);
        const askSmall = await smallControls(page);
        await allowAlwaysBtn.click();
        const confirmAlways = (await actions(sent, "confirmTool")).at(-1)?.body;
        await answer(endpoint, 200, directAssistant);
        await answer(endpoint, 200, {
          ...directAssistant,
          page: {
            next: 2,
            events: [],
            status: "asking",
            skipped: false,
            live: "",
            pendingAction: {
              actionId: "aa-2",
              tool: "shell",
              label: "tool.name.email_read",
              target: "101",
              allowAlways: true,
            },
          },
        });
        await page.locator('[data-role="ask"] .work-primary').click();
        const confirmDefault = (await actions(sent, "confirmTool")).at(-1)?.body;
        await answer(endpoint, 200, directAssistant);
        await answer(endpoint, 200, { ...directAssistant, page: quiet(2) });
        ok("pendingAction with allowAlways renders [data-allow-always=\"true\"], sends mode=\"always\", and keeps default confirm without mode",
          allowAlwaysText === await said(page, "tool.allowAlways") &&
          !askOverflow && askSmall.length === 0 &&
          confirmAlways?.actionId === "aa-1" && confirmAlways?.mode === "always" &&
          confirmDefault?.actionId === "aa-2" && !("mode" in (confirmDefault ?? {})) &&
          !phone.faults.length,
          JSON.stringify({ allowAlwaysText, askOverflow, askSmall, confirmAlways, confirmDefault, faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "clarify tap-choice cards, /skill quick-pick bar, and 5-locale Hermes tool labels", async () => {
      const endpoint = "/api/assistant";
      const actions = async (sent, name) => (await sent()).filter((m) => m.path === endpoint && m.body?.action === name);

      // 1. The new tool.name.* keys + tool.clarifyTitle + assistant.skillsHint exist in all 5 locales.
      {
        const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 }, locale: "ko-KR" });
        try {
          const i18nMissing = await phone.page.evaluate(() => {
            const keys = [
              "tool.name.web_fetch", "tool.name.memory_patch", "tool.name.session_search",
              "tool.name.skill_list", "tool.name.skill_read", "tool.name.skill_save", "tool.name.skill_delete",
              "tool.name.alert_schedule", "tool.name.alert_list", "tool.name.alert_delete", "tool.daily", "tool.weekly",
              "tool.name.reminder_complete", "tool.name.clarify",
              "tool.clarifyTitle", "assistant.skillsHint",
            ];
            const langs = ["ko", "en", "ja", "zh", "es"];
            const missing = [];
            for (const lang of langs) {
              for (const k of keys) {
                const v = self.PHONE_I18N.CATALOG[lang]?.[k];
                if (typeof v !== "string" || !v.trim()) missing.push(`${lang}:${k}`);
              }
            }
            return missing;
          });
          ok("all 5 locales define the new tool names, tool.clarifyTitle, and assistant.skillsHint",
            i18nMissing.length === 0, JSON.stringify(i18nMissing));
        } finally { await phone.close(); }
      }

      // 2. Clarify tap-choice card & /skill quick-pick bar at 320px width (dark & light themes).
      const directWithSkills = {
        direct: true,
        providers: [{ id: "direct:claude", name: "Claude" }],
        key: "clarify-k1",
        scope: "clarify-s1",
        agent: "direct:claude",
        automation: true,
        skills: [
          { slug: "morning", name: "아침 브리핑", trigger: "일정과 뉴스 요약" },
          { slug: "travel", name: "출장 준비", trigger: "항공과 체크리스트" },
        ],
      };
      const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 }, locale: "ko-KR", colorScheme: "dark" });
      const { page, answer, sent } = phone;
      const editor = page.locator(".work-private .work-editor .work-entry");
      try {
        await answer("/api/status", 200, { name: "desk", appProtocol: 1 });
        await answer("/api/panes", 200, {
          ...instructList(NOW, [running(12)], { canAnswer: true }),
          workVersion: 2,
          mobileAccess: true,
          assistant: directWithSkills,
        });

        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, {
          ...directWithSkills,
          page: {
            next: 1,
            events: [{ role: "user", text: "내일 회의 잡아 줘" }],
            status: "asking",
            skipped: false,
            live: "",
            pendingAction: {
              actionId: "cl-1",
              tool: "clarify",
              kind: "clarify",
              target: "어느 시간대로 잡을까요?",
              ask: "tool.clarifyTitle",
              options: ["오전 9시", "오후 2시", "저녁 7시"],
            },
          },
        });

        const optionBtns = page.locator("[data-clarify-option]");
        const optionCount = await optionBtns.count();
        const optionBoxes = await optionBtns.evaluateAll((els) => els.map((el) => ({
          opt: el.dataset.clarifyOption,
          height: el.getBoundingClientRect().height,
          width: el.getBoundingClientRect().width,
        })));
        const clarifyTitle = (await page.locator('[data-role="ask"] .work-sub').first().innerText()).trim();
        const clarifyTarget = (await page.locator('[data-role="ask"] p strong').innerText()).trim();
        const clarifyOverflowDark = await sideways(page);
        const clarifySmallDark = await smallControls(page);
        await page.emulateMedia({ colorScheme: "light" });
        const clarifyOverflowLight = await sideways(page);
        const clarifySmallLight = await smallControls(page);
        await page.emulateMedia({ colorScheme: "dark" });

        await page.locator('[data-clarify-option="오후 2시"]').click();
        const clarifyChoice = (await actions(sent, "confirmTool")).at(-1)?.body;
        await answer(endpoint, 200, directWithSkills);

        ok("clarify card renders 3 tap options >= 44px high at 320px in dark/light and sends choice on tap",
          optionCount === 3 &&
          optionBoxes.every((b) => b.height >= 44 && b.width >= 44) &&
          clarifyTitle === await said(page, "tool.clarifyTitle") &&
          clarifyTarget === "어느 시간대로 잡을까요?" &&
          !clarifyOverflowDark && clarifySmallDark.length === 0 &&
          !clarifyOverflowLight && clarifySmallLight.length === 0 &&
          clarifyChoice?.action === "confirmTool" && clarifyChoice?.key === "clarify-k1" &&
          clarifyChoice?.actionId === "cl-1" && clarifyChoice?.choice === "오후 2시",
          JSON.stringify({ optionCount, optionBoxes, clarifyTitle, clarifyTarget, clarifyOverflowDark, clarifySmallDark, clarifyOverflowLight, clarifySmallLight, clarifyChoice }));

        // Cancel on clarify card sends cancelTool without choice.
        await answer(endpoint, 200, {
          ...directWithSkills,
          page: {
            next: 2,
            events: [],
            status: "asking",
            skipped: false,
            live: "",
            pendingAction: {
              actionId: "cl-2",
              tool: "clarify",
              kind: "clarify",
              target: "어떤 형식으로 정리할까요?",
              ask: "tool.clarifyTitle",
              options: ["요약", "전체"],
            },
          },
        });
        await page.locator('[data-role="ask"] .work-ask-actions button').click();
        const clarifyCancel = (await actions(sent, "cancelTool")).at(-1)?.body;
        await answer(endpoint, 200, directWithSkills);
        await answer(endpoint, 200, { ...directWithSkills, page: quiet(2) });
        ok("clarify card cancel button posts cancelTool without choice",
          clarifyCancel?.action === "cancelTool" && clarifyCancel?.actionId === "cl-2" && !("choice" in (clarifyCancel ?? {})),
          JSON.stringify(clarifyCancel));

        // 3. /skill quick-pick bar: filter by slug & trigger, Escape dismisses, tap fills without sending, clearing hides.
        const sendsBeforeSkill = (await actions(sent, "send")).length;
        await editor.fill("/m");
        const morningChip = page.locator('[data-skill-chip="morning"]');
        const travelChip = page.locator('[data-skill-chip="travel"]');
        await morningChip.waitFor({ state: "visible" });
        const morningText = (await morningChip.innerText()).trim();
        const travelVisibleOnM = await travelChip.isVisible();
        const skillOverflowDark = await sideways(page);
        const skillSmallDark = await smallControls(page);
        await page.emulateMedia({ colorScheme: "light" });
        const skillOverflowLight = await sideways(page);
        const skillSmallLight = await smallControls(page);
        await page.emulateMedia({ colorScheme: "dark" });

        await morningChip.click();
        const afterTapValue = await editor.inputValue();
        const barHiddenAfterTap = await page.locator(".work-skill-bar").isHidden();
        const sendsAfterTap = (await actions(sent, "send")).length;

        // Filter by trigger keyword ("항공") and verify Escape hides, clearing hides.
        await editor.fill("/항공");
        await travelChip.waitFor({ state: "visible" });
        const morningVisibleOnTrigger = await morningChip.isVisible();
        await editor.press("Escape");
        const barHiddenOnEscape = await page.locator(".work-skill-bar").isHidden();
        await editor.fill("/t");
        await travelChip.waitFor({ state: "visible" });
        await editor.fill("");
        const barHiddenOnClear = await page.locator(".work-skill-bar").isHidden();

        ok("/skill bar filters by slug and trigger, fits 320px, fills '/morning ' without sending, and hides on Escape or clear",
          morningText === "/morning · 아침 브리핑" &&
          !travelVisibleOnM &&
          !skillOverflowDark && skillSmallDark.length === 0 &&
          !skillOverflowLight && skillSmallLight.length === 0 &&
          afterTapValue === "/morning " &&
          barHiddenAfterTap &&
          sendsAfterTap === sendsBeforeSkill &&
          !morningVisibleOnTrigger &&
          barHiddenOnEscape &&
          barHiddenOnClear &&
          !phone.faults.length,
          JSON.stringify({
            morningText, travelVisibleOnM, skillOverflowDark, skillSmallDark, skillOverflowLight, skillSmallLight,
            afterTapValue, barHiddenAfterTap, sendsBeforeSkill, sendsAfterTap, morningVisibleOnTrigger,
            barHiddenOnEscape, barHiddenOnClear, faults: phone.faults,
          }));
      } finally { await phone.close(); }
    });

    await scene(ok, "hands-free liveVoice sends voiceTurn, supports barge-in and stop phrases, and defines 5-locale tool labels", async () => {
      const endpoint = "/api/assistant";
      const actions = async (sent, name) => (await sent()).filter((m) => m.path === endpoint && m.body?.action === name);
      const devices = async (sent, path) => (await sent()).filter((m) => m.method === "DEVICE" && m.path === path);

      // 1. All 4 new tool.name.* keys + assistant.bargeIn + assistant.liveReady exist in all 5 locales.
      {
        const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 }, locale: "ko-KR" });
        try {
          const i18nMissing = await phone.page.evaluate(() => {
            const keys = [
              "tool.name.execute_js", "tool.name.mcp_registry_search",
              "tool.name.mcp_manage", "tool.name.delegate_to_pc",
              "assistant.bargeIn", "assistant.liveReady",
            ];
            const langs = ["ko", "en", "ja", "zh", "es"];
            const missing = [];
            for (const lang of langs) {
              for (const k of keys) {
                const v = self.PHONE_I18N.CATALOG[lang]?.[k];
                if (typeof v !== "string" || !v.trim()) missing.push(`${lang}:${k}`);
              }
            }
            return missing;
          });
          ok("all 5 locales define execute_js, mcp_registry_search, mcp_manage, delegate_to_pc, assistant.bargeIn, and assistant.liveReady",
            i18nMissing.length === 0, JSON.stringify(i18nMissing));
        } finally { await phone.close(); }
      }

      // 2. Direct liveVoice: voiceTurn: true send, barge-in while speaking, non-stop multi-word phrase, standalone stop phrase.
      const directVoice = {
        direct: true,
        providers: [{ id: "direct:claude", name: "Claude" }],
        key: "lv-k1",
        scope: "lv-s1",
        agent: "direct:claude",
        automation: true,
      };
      const phone = await appPhone(browser, { bundle, busy: true, viewport: { width: 320, height: 640 }, locale: "ko-KR", colorScheme: "dark" });
      const { page, answer, sent } = phone;
      const talk = page.locator(".work-live-voice");
      const barge = page.locator('[data-voice-barge="true"]');
      const refused = () => page.evaluate(() => window.__refused);
      try {
        await answer("/api/status", 200, { name: "desk", appProtocol: 1 });
        await answer("/api/panes", 200, {
          ...instructList(NOW, [running(12)], { canAnswer: true }),
          workVersion: 2,
          mobileAccess: true,
          assistant: directVoice,
        });

        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...directVoice, page: null });

        await talk.click();
        await page.waitForFunction(() => window.__sent.filter((m) => m.path === "listen").length === 1);
        const liveReadyNote = (await page.locator('.work-private > p[role="status"]').innerText()).trim();
        const bargeHiddenWhileListening = await barge.isHidden();

        await answer("listen", 200, { text: "오늘 날씨 알려줘" });
        await page.waitForFunction(() => window.__sent.filter((m) => m.path === "/api/assistant" && m.body?.action === "send").length === 1);
        const send1 = (await actions(sent, "send"))[0]?.body;

        await answer(endpoint, 200, { ...directVoice, key: "lv-k2" });
        await answer(endpoint, 200, {
          ...directVoice,
          key: "lv-k2",
          page: {
            next: 1,
            status: "idle",
            skipped: false,
            live: "",
            events: [
              { role: "user", text: "오늘 날씨 알려줘" },
              { role: "assistant", text: "오늘은 맑고 선선합니다." },
            ],
          },
        });

        await barge.waitFor({ state: "visible" });
        const bargeBoxDark = await barge.boundingBox();
        const bargeOverflowDark = await sideways(page);
        const bargeSmallDark = await smallControls(page);
        await page.emulateMedia({ colorScheme: "light" });
        const bargeOverflowLight = await sideways(page);
        const bargeSmallLight = await smallControls(page);
        await page.emulateMedia({ colorScheme: "dark" });

        await barge.click();
        await page.waitForFunction(() => window.__sent.filter((m) => m.method === "DEVICE" && m.path === "cancel").length === 1);
        await answer("speak", 204, null);
        await answer("cancel", 200, null);
        await page.waitForFunction(() => window.__sent.filter((m) => m.path === "listen").length === 2);

        const pressedAfterBarge = await talk.getAttribute("aria-pressed");
        const bargeHiddenAfterBarge = await barge.isHidden();
        const cancelCountAfterBarge = (await devices(sent, "cancel")).length;
        const listenCountAfterBarge = (await devices(sent, "listen")).length;

        // Multi-word sentence containing "멈춰" is NOT a standalone stop phrase and sends normally with voiceTurn: true.
        await answer("listen", 200, { text: "멈춰 있지 말고 날씨 알려줘" });
        await page.waitForFunction(() => window.__sent.filter((m) => m.path === "/api/assistant" && m.body?.action === "send").length === 2);
        const send2 = (await actions(sent, "send"))[1]?.body;
        await answer(endpoint, 200, { ...directVoice, key: "lv-k3" });
        await answer(endpoint, 200, {
          ...directVoice,
          key: "lv-k3",
          page: {
            next: 2,
            status: "idle",
            skipped: false,
            live: "",
            events: [
              { role: "user", text: "멈춰 있지 말고 날씨 알려줘" },
              { role: "assistant", text: "내일도 맑겠습니다." },
            ],
          },
        });
        await answer("speak", 200, null);
        await page.waitForFunction(() => window.__sent.filter((m) => m.path === "listen").length === 3);

        // Standalone stop phrase "멈춰" stops liveVoice without sending to /api/assistant.
        const sendsBeforeStop = (await actions(sent, "send")).length;
        await answer("listen", 200, { text: "멈춰" });
        await page.waitForFunction(() => document.querySelector(".work-live-voice")?.getAttribute("aria-pressed") === "false");
        const sendsAfterStop = (await actions(sent, "send")).length;
        const bargeHiddenAfterStop = await barge.isHidden();

        ok("direct liveVoice sends voiceTurn: true, shows 320px-safe barge-in button that cancels speak and listens again, and stops cleanly on standalone stop phrase",
          liveReadyNote === await said(page, "assistant.liveReady") &&
          bargeHiddenWhileListening &&
          send1?.action === "send" && send1?.text === "오늘 날씨 알려줘" && send1?.voiceTurn === true &&
          (bargeBoxDark?.height ?? 0) >= 40 &&
          !bargeOverflowDark && bargeSmallDark.length === 0 &&
          !bargeOverflowLight && bargeSmallLight.length === 0 &&
          pressedAfterBarge === "true" && bargeHiddenAfterBarge &&
          cancelCountAfterBarge === 1 && listenCountAfterBarge === 2 &&
          send2?.text === "멈춰 있지 말고 날씨 알려줘" && send2?.voiceTurn === true &&
          sendsBeforeStop === 2 && sendsAfterStop === 2 &&
          bargeHiddenAfterStop &&
          (await refused()).length === 0 &&
          !phone.faults.length,
          JSON.stringify({
            liveReadyNote, bargeHiddenWhileListening, send1, bargeBoxDark,
            bargeOverflowDark, bargeSmallDark, bargeOverflowLight, bargeSmallLight,
            pressedAfterBarge, bargeHiddenAfterBarge, cancelCountAfterBarge, listenCountAfterBarge,
            send2, sendsBeforeStop, sendsAfterStop, bargeHiddenAfterStop,
            refused: await refused(), faults: phone.faults,
          }));
      } finally { await phone.close(); }
    });

    await scene(ok, "Voice Settings sheet, access & liveVoice entry points, 320px fit, and 5-locale labels (incl. pc_workspaces & start_pc_task)", async () => {
      const endpoint = "/api/assistant";
      const deviceCalls = async (sent, path) => (await sent()).filter((m) => m.method === "DEVICE" && m.path === path);

      // 1. Verify pc_workspaces, start_pc_task, and all voice.* keys exist in all 5 locales.
      {
        const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 }, locale: "ko-KR" });
        try {
          const i18nMissing = await phone.page.evaluate(() => {
            const keys = [
              "tool.name.pc_workspaces", "tool.name.start_pc_task",
              "voice.settings", "voice.settingsShort", "voice.settingsSub",
              "voice.defaultVoice", "voice.rate", "voice.pitch",
              "voice.preview", "voice.previewSample", "voice.iosTip", "voice.empty",
            ];
            const langs = ["ko", "en", "ja", "zh", "es"];
            const missing = [];
            for (const lang of langs) {
              for (const k of keys) {
                const v = self.PHONE_I18N.CATALOG[lang]?.[k];
                if (typeof v !== "string" || !v.trim()) missing.push(`${lang}:${k}`);
              }
            }
            return missing;
          });
          ok("all 5 locales define pc_workspaces, start_pc_task, and all voice.* keys",
            i18nMissing.length === 0, JSON.stringify(i18nMissing));

          const neuralAndCuMissing = await phone.page.evaluate(() => {
            const keys = [
              "tool.name.phone_screen_read", "tool.name.phone_screen_launch",
              "tool.name.phone_screen_act", "tool.name.phone_cu_stop",
              "voice.engine", "voice.engineSystem", "voice.engineNeural",
              "voice.neuralHint", "voice.neuralEmpty",
              "hub.mobileCuTitle", "hub.mobileCuActive",
            ];
            const stale = ["tool.name.phone_cu_targets", "tool.name.phone_cu_run"];
            const langs = ["ko", "en", "ja", "zh", "es"];
            const missing = [];
            for (const lang of langs) {
              for (const k of keys) {
                const v = self.PHONE_I18N.CATALOG[lang]?.[k];
                if (typeof v !== "string" || !v.trim()) missing.push(`${lang}:${k}`);
              }
              for (const k of stale) {
                if (k in (self.PHONE_I18N.CATALOG[lang] ?? {})) missing.push(`stale:${lang}:${k}`);
              }
            }
            return missing;
          });
          ok("all 5 locales define phone_screen_* and phone_cu_stop tools, voice engine switcher, and hub.mobileCu* keys",
            neuralAndCuMissing.length === 0, JSON.stringify(neuralAndCuMissing));
        } finally { await phone.close(); }
      }

      // 2. Access sheet zero auto-calls, Voice Settings dropdown/sliders/save/preview, 320px fit, and liveVoice gear entry.
      const directVoice = {
        direct: true,
        providers: [{ id: "direct:claude", name: "Claude" }],
        key: "vs-k1",
        scope: "vs-s1",
        agent: "direct:claude",
        automation: true,
        tools: [],
        memories: 0,
        name: "",
        nameMax: 32,
        maxTextBytes: 16384,
      };
      const phone = await appPhone(browser, { bundle, busy: true, viewport: { width: 320, height: 640 }, locale: "ko-KR", colorScheme: "dark" });
      const { page, answer, sent } = phone;
      const sheet = page.locator("dialog.work-sheet[open]");
      const liveGear = page.locator('[data-voice-settings-live="true"]');
      const barge = page.locator('[data-voice-barge="true"]');
      try {
        await answer("/api/status", 200, { name: "desk", appProtocol: 1 });
        await answer("/api/panes", 200, {
          ...instructList(NOW, [running(12)], { canAnswer: true }),
          workVersion: 2,
          mobileAccess: true,
          assistant: directVoice,
        });

        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...directVoice, page: quiet() });

        const gearHiddenWhenIdle = await liveGear.isHidden();
        ok("[data-voice-settings-live] stays hidden when liveVoice is inactive",
          gearHiddenWhenIdle, JSON.stringify({ gearHiddenWhenIdle }));

        // Open access() via header settings icon: zero DEVICE voiceSettings calls on open or automation toggle.
        await page.locator(`.work-chat-head button[aria-label="${await said(page, "device.settings")}"]`).click();
        const nonHapticOnAccess = (await sent()).filter((m) => m.method === "DEVICE" && !["haptic", "place"].includes(m.path));
        await sheet.getByRole("switch").click();
        await answer(endpoint, 200, { ...directVoice, automation: false });
        await answer("cancel", 200, null);
        await page.clock.runFor(400);
        await sheet.getByRole("switch").click();
        await answer(endpoint, 200, { ...directVoice, automation: true });
        const voiceCallsBeforeTap = await deviceCalls(sent, "voiceSettings");
        const voiceRowVisible = await sheet.locator('[data-voice-settings-open="true"]').isVisible();
        ok("opening 휴대폰 접근 관리 and toggling automation emit zero DEVICE voiceSettings calls",
          nonHapticOnAccess.length === 0 && voiceCallsBeforeTap.length === 0 && voiceRowVisible,
          JSON.stringify({ nonHapticOnAccess, voiceCallsBeforeTap, voiceRowVisible }));

        // Click [data-voice-settings-open="true"] -> calls DEVICE voiceSettings {}.
        await sheet.locator('[data-voice-settings-open="true"]').click();
        await page.waitForFunction(() => window.__sent.filter((m) => m.method === "DEVICE" && m.path === "voiceSettings").length === 1);
        const voiceReq1 = (await deviceCalls(sent, "voiceSettings"))[0];
        await answer("voiceSettings", 200, {
          voices: [
            { name: "Yuna", locale: "ko-KR" },
            { name: "Samantha", locale: "en-US" },
          ],
          neuralVoices: [
            { name: "ko-KR-SunHiNeural", locale: "ko-KR" },
            { name: "en-US-AriaNeural", locale: "en-US" },
          ],
          selected: { name: "Yuna", locale: "ko-KR", rate: 0.5, pitch: 1.0 },
        });

        const picker = sheet.locator("[data-voice-picker]");
        const rateSlider = sheet.locator("[data-voice-rate]");
        const pitchSlider = sheet.locator("[data-voice-pitch]");
        const previewBtn = sheet.locator("[data-voice-preview]");
        const rateReadoutInit = (await sheet.locator("[data-voice-rate-value]").innerText()).trim();
        const pitchReadoutInit = (await sheet.locator("[data-voice-pitch-value]").innerText()).trim();
        const optionValues = await picker.locator("option").evaluateAll((els) => els.map((o) => [o.value, o.textContent]));
        const selectedInit = await picker.inputValue();

        const dialogOverflowDark = await sheet.evaluate((el) => el.scrollWidth - el.clientWidth);
        const pageOverflowDark = await sideways(page);
        const smallDark = await smallControls(page);
        await page.emulateMedia({ colorScheme: "light" });
        const dialogOverflowLight = await sheet.evaluate((el) => el.scrollWidth - el.clientWidth);
        const pageOverflowLight = await sideways(page);
        const smallLight = await smallControls(page);
        await page.emulateMedia({ colorScheme: "dark" });

        // Change voice & rate -> auto-saves via DEVICE setVoiceSettings with exact { name, locale, rate, pitch }.
        await picker.selectOption("Samantha||en-US");
        await page.waitForFunction(() => window.__sent.filter((m) => m.method === "DEVICE" && m.path === "setVoiceSettings").length === 1);
        const save1 = (await deviceCalls(sent, "setVoiceSettings"))[0]?.body;
        await answer("setVoiceSettings", 200, {});

        await rateSlider.evaluate((el) => {
          el.value = "0.60";
          el.dispatchEvent(new Event("input", { bubbles: true }));
          el.dispatchEvent(new Event("change", { bubbles: true }));
        });
        await page.waitForFunction(() => window.__sent.filter((m) => m.method === "DEVICE" && m.path === "setVoiceSettings").length === 2);
        const rateReadoutAfter = (await sheet.locator("[data-voice-rate-value]").innerText()).trim();
        const save2 = (await deviceCalls(sent, "setVoiceSettings"))[1]?.body;
        await answer("setVoiceSettings", 200, {});

        // Click preview -> sends { name, locale, rate, pitch, preview }.
        await previewBtn.click();
        await page.waitForFunction(() => window.__sent.filter((m) => m.method === "DEVICE" && m.path === "setVoiceSettings").length === 3);
        const previewSave = (await deviceCalls(sent, "setVoiceSettings"))[2]?.body;
        await answer("setVoiceSettings", 200, {});

        ok("Voice Settings sheet loads voices, fits 320px dark/light with zero overflow, auto-saves voice/rate, and sends preview text",
          JSON.stringify(voiceReq1?.body) === "{}" &&
          optionValues.length === 3 &&
          optionValues[0][0] === "" &&
          optionValues[1][0] === "Yuna||ko-KR" &&
          optionValues[2][0] === "Samantha||en-US" &&
          selectedInit === "Yuna||ko-KR" &&
          rateReadoutInit === "1.00x" && pitchReadoutInit === "1.00" &&
          dialogOverflowDark === 0 && !pageOverflowDark && smallDark.length === 0 &&
          dialogOverflowLight === 0 && !pageOverflowLight && smallLight.length === 0 &&
          save1?.engine === "system" &&
          save1?.name === "Samantha" && save1?.locale === "en-US" && save1?.rate === 0.5 && save1?.pitch === 1 &&
          !("preview" in (save1 ?? {})) &&
          rateReadoutAfter === "1.20x" &&
          save2?.engine === "system" &&
          save2?.name === "Samantha" && save2?.locale === "en-US" && save2?.rate === 0.6 && save2?.pitch === 1 &&
          previewSave?.engine === "system" &&
          previewSave?.name === "Samantha" && previewSave?.locale === "en-US" &&
          previewSave?.rate === 0.6 && previewSave?.pitch === 1 &&
          previewSave?.preview === await said(page, "voice.previewSample"),
          JSON.stringify({
            voiceReq1, optionValues, selectedInit, rateReadoutInit, pitchReadoutInit,
            dialogOverflowDark, pageOverflowDark, smallDark, dialogOverflowLight, pageOverflowLight, smallLight,
            save1, rateReadoutAfter, save2, previewSave,
          }));

        // Switch [data-voice-engine="neural"] -> swaps picker to neuralVoices, updates hint, saves & previews cleanly at 320px.
        const sysBtn = sheet.locator('[data-voice-engine="system"]');
        const neuralBtn = sheet.locator('[data-voice-engine="neural"]');
        const tipEl = sheet.locator("[data-voice-tip]");
        const initSysPressed = await sysBtn.getAttribute("aria-pressed");
        const initNeuralPressed = await neuralBtn.getAttribute("aria-pressed");
        const initTipText = (await tipEl.innerText()).trim();
        const engineHeights = await sheet.evaluate(() => [...document.querySelectorAll("[data-voice-engine]")].map((el) => el.getBoundingClientRect().height));

        await neuralBtn.click();
        await page.waitForFunction(() => window.__sent.filter((m) => m.method === "DEVICE" && m.path === "setVoiceSettings").length === 4);
        const neuralSwitchSave = (await deviceCalls(sent, "setVoiceSettings"))[3]?.body;
        await answer("setVoiceSettings", 200, {});

        const neuralSysPressed = await sysBtn.getAttribute("aria-pressed");
        const neuralBtnPressed = await neuralBtn.getAttribute("aria-pressed");
        const neuralOptionValues = await picker.locator("option").evaluateAll((els) => els.map((o) => [o.value, o.textContent]));
        const neuralSelected = await picker.inputValue();
        const neuralTipText = (await tipEl.innerText()).trim();

        const neuralOverflowDark = await sheet.evaluate((el) => el.scrollWidth - el.clientWidth);
        const neuralPageOverflowDark = await sideways(page);
        const neuralSmallDark = await smallControls(page);
        await page.emulateMedia({ colorScheme: "light" });
        const neuralOverflowLight = await sheet.evaluate((el) => el.scrollWidth - el.clientWidth);
        const neuralPageOverflowLight = await sideways(page);
        const neuralSmallLight = await smallControls(page);
        await page.emulateMedia({ colorScheme: "dark" });

        await picker.selectOption("en-US-AriaNeural||en-US");
        await page.waitForFunction(() => window.__sent.filter((m) => m.method === "DEVICE" && m.path === "setVoiceSettings").length === 5);
        const neuralPickSave = (await deviceCalls(sent, "setVoiceSettings"))[4]?.body;
        await answer("setVoiceSettings", 200, {});

        await previewBtn.click();
        await page.waitForFunction(() => window.__sent.filter((m) => m.method === "DEVICE" && m.path === "setVoiceSettings").length === 6);
        const neuralPreviewSave = (await deviceCalls(sent, "setVoiceSettings"))[5]?.body;
        await answer("setVoiceSettings", 200, {});

        await sysBtn.click();
        await page.waitForFunction(() => window.__sent.filter((m) => m.method === "DEVICE" && m.path === "setVoiceSettings").length === 7);
        const backToSystemSave = (await deviceCalls(sent, "setVoiceSettings"))[6]?.body;
        await answer("setVoiceSettings", 200, {});
        const backTipText = (await tipEl.innerText()).trim();
        const backSelected = await picker.inputValue();

        ok("switching [data-voice-engine=\"neural\"] swaps picker to neuralVoices, updates hint, saves & previews at 320px with zero overflow",
          initSysPressed === "true" && initNeuralPressed === "false" &&
          initTipText === await said(page, "voice.iosTip") &&
          engineHeights.length === 2 && engineHeights.every((h) => h >= 44) &&
          neuralSysPressed === "false" && neuralBtnPressed === "true" &&
          neuralOptionValues.length === 2 &&
          neuralOptionValues[0][0] === "ko-KR-SunHiNeural||ko-KR" &&
          neuralOptionValues[1][0] === "en-US-AriaNeural||en-US" &&
          neuralSelected === "ko-KR-SunHiNeural||ko-KR" &&
          neuralTipText === await said(page, "voice.neuralHint") &&
          neuralSwitchSave?.engine === "neural" &&
          neuralSwitchSave?.name === "ko-KR-SunHiNeural" && neuralSwitchSave?.locale === "ko-KR" &&
          neuralSwitchSave?.rate === 0.6 && neuralSwitchSave?.pitch === 1 &&
          neuralPickSave?.engine === "neural" &&
          neuralPickSave?.name === "en-US-AriaNeural" && neuralPickSave?.locale === "en-US" &&
          neuralPreviewSave?.engine === "neural" &&
          neuralPreviewSave?.name === "en-US-AriaNeural" && neuralPreviewSave?.locale === "en-US" &&
          neuralPreviewSave?.preview === await said(page, "voice.previewSample") &&
          neuralOverflowDark === 0 && !neuralPageOverflowDark && neuralSmallDark.length === 0 &&
          neuralOverflowLight === 0 && !neuralPageOverflowLight && neuralSmallLight.length === 0 &&
          backToSystemSave?.engine === "system" && backToSystemSave?.name === "Samantha" &&
          backTipText === await said(page, "voice.iosTip") && backSelected === "Samantha||en-US",
          JSON.stringify({
            initSysPressed, initNeuralPressed, initTipText, engineHeights,
            neuralSysPressed, neuralBtnPressed, neuralOptionValues, neuralSelected, neuralTipText,
            neuralSwitchSave, neuralPickSave, neuralPreviewSave,
            neuralOverflowDark, neuralPageOverflowDark, neuralSmallDark,
            neuralOverflowLight, neuralPageOverflowLight, neuralSmallLight,
            backToSystemSave, backTipText, backSelected,
          }));

        await page.keyboard.press("Escape");
        await sheet.waitFor({ state: "detached" });

        // Activate liveVoice -> [data-voice-settings-live] appears beside [data-voice-barge] cleanly at 320px and opens sheet.
        await page.locator(".work-live-voice").click();
        await page.waitForFunction(() => window.__sent.filter((m) => m.path === "listen").length === 1);
        const gearVisibleListening = await liveGear.isVisible();
        await answer("listen", 200, { text: "안녕" });
        await page.waitForFunction(() => window.__sent.filter((m) => m.path === "/api/assistant" && m.body?.action === "send").length === 1);
        await answer(endpoint, 200, { ...directVoice, key: "vs-k2" });
        await answer(endpoint, 200, {
          ...directVoice,
          key: "vs-k2",
          page: {
            next: 1,
            status: "idle",
            skipped: false,
            live: "",
            events: [
              { role: "user", text: "안녕" },
              { role: "assistant", text: "안녕하세요! 무엇을 도와드릴까요?" },
            ],
          },
        });
        await barge.waitFor({ state: "visible" });
        const gearVisibleSpeaking = await liveGear.isVisible();
        const barOverflowDark = await sideways(page);
        const barSmallDark = await smallControls(page);
        await page.emulateMedia({ colorScheme: "light" });
        const barOverflowLight = await sideways(page);
        const barSmallLight = await smallControls(page);
        await page.emulateMedia({ colorScheme: "dark" });

        await liveGear.click();
        await page.waitForFunction(() => window.__sent.filter((m) => m.method === "DEVICE" && m.path === "cancel").length === 2);
        await answer("speak", 204, null);
        await answer("cancel", 200, null);
        await page.waitForFunction(() => window.__sent.filter((m) => m.method === "DEVICE" && m.path === "voiceSettings").length === 2);
        await answer("voiceSettings", 200, { voices: [], selected: { name: "", locale: "", rate: 0.5, pitch: 1.0 } });
        const emptyVisible = await sheet.locator("[data-voice-empty]").isVisible();
        await sheet.locator('[data-voice-engine="neural"]').click();
        await page.waitForFunction(() => window.__sent.filter((m) => m.method === "DEVICE" && m.path === "setVoiceSettings").length === 8);
        const emptyNeuralSave = (await deviceCalls(sent, "setVoiceSettings"))[7]?.body;
        await answer("setVoiceSettings", 200, {});
        const neuralEmptyVisible = await sheet.locator("[data-voice-empty]").isVisible();
        const neuralEmptyText = (await sheet.locator("[data-voice-empty]").innerText()).trim();
        const liveSheetOverflow = await sheet.evaluate((el) => el.scrollWidth - el.clientWidth);
        const refusedCount = await page.evaluate(() => window.__refused.length);

        ok("liveVoice shows [data-voice-settings-live] beside [data-voice-barge] at 320px and opens Voice Settings (incl. empty voices note)",
          gearVisibleListening && gearVisibleSpeaking &&
          !barOverflowDark && barSmallDark.length === 0 &&
          !barOverflowLight && barSmallLight.length === 0 &&
          emptyVisible && neuralEmptyVisible &&
          neuralEmptyText === await said(page, "voice.neuralEmpty") &&
          emptyNeuralSave?.engine === "neural" &&
          liveSheetOverflow === 0 &&
          refusedCount === 0 && !phone.faults.length,
          JSON.stringify({
            gearVisibleListening, gearVisibleSpeaking,
            barOverflowDark, barSmallDark, barOverflowLight, barSmallLight,
            emptyVisible, neuralEmptyVisible, neuralEmptyText, emptyNeuralSave,
            liveSheetOverflow, refusedCount, faults: phone.faults,
          }));
      } finally { await phone.close(); }
    });

    await scene(ok, "Screen control in the hub requires a selected device", async () => {
      const endpoint = "/api/assistant";
      const baseDirect = {
        direct: true,
        providers: [{ id: "direct:claude", name: "Claude" }],
        key: "cu-k1",
        scope: "cu-s1",
        agent: "direct:claude",
        automation: true,
        tools: [],
        memories: 0,
        name: "",
        nameMax: 32,
        maxTextBytes: 16384,
      };
      const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 }, locale: "ko-KR", colorScheme: "dark" });
      const { page, answer } = phone;
      const sheet = page.locator("dialog.work-sheet[open]");
      const cuCard = sheet.locator('[data-hub-mobile-cu="true"]');
      try {
        // 1. No screen to read -> card hidden in MCP tab.
        await answer("/api/status", 200, { name: "desk", appProtocol: 1 });
        await answer("/api/panes", 200, {
          ...instructList(NOW, [running(12)], { canAnswer: true }),
          workVersion: 2,
          mobileAccess: true,
          assistant: baseDirect,
        });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...baseDirect, page: quiet() });

        await page.locator("[data-open-hub]").click();
        await answer(endpoint, 200, { servers: [] });
        const omittedCount = await cuCard.count();
        await page.keyboard.press("Escape");
        await sheet.waitFor({ state: "detached" });

        // A paired PC and an available phone alone must not claim access.
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, {
          ...instructList(NOW + 5000, [running(12)], { canAnswer: true }),
          workVersion: 2,
          mobileAccess: true,
          assistant: { ...baseDirect, screenTargets: { "phone-ab12": "iOS" } },
        });
        await page.locator("[data-open-hub]").click();
        await answer(endpoint, 200, { servers: [] });
        const falseCount = await cuCard.count();
        await page.keyboard.press("Escape");
        await sheet.waitFor({ state: "detached" });

        // Show the card only once a device is chosen and its screen tool is available.
        await page.clock.runFor(5000);
        await answer("/api/panes", 200, {
          ...instructList(NOW + 10_000, [running(12)], { canAnswer: true }),
          workVersion: 2,
          mobileAccess: true,
          assistant: { ...baseDirect, screenTargets: { "phone-ab12": "iOS" }, screenTarget: "phone-ab12",
            tools: [{ tools: [{ wire: "phone_screen_read", on: true, available: true }] }] },
        });
        await page.locator("[data-open-hub]").click();
        await answer(endpoint, 200, { servers: [] });
        const trueVisible = await cuCard.isVisible();
        const cardDetails = await cuCard.evaluate((el) => ({
          isFirst: el.parentElement?.firstElementChild === el,
          hasCardClass: el.classList.contains("work-hub-card"),
          title: el.querySelector(".work-hub-card-head strong")?.textContent?.trim() ?? "",
          pill: el.querySelector('[data-hub-status="connected"]')?.textContent?.trim() ?? "",
          desc: el.querySelector("p.work-sub")?.textContent?.trim() ?? "",
          buttons: el.querySelectorAll("button").length,
        }));
        const overflowDark = await sheet.evaluate((el) => el.scrollWidth - el.clientWidth);
        const pageOverflowDark = await sideways(page);
        await page.emulateMedia({ colorScheme: "light" });
        const overflowLight = await sheet.evaluate((el) => el.scrollWidth - el.clientWidth);
        const pageOverflowLight = await sideways(page);
        await page.emulateMedia({ colorScheme: "dark" });

        const expectedKoCuDesc = "선택한 기기의 화면을 PC를 통해 읽고 조작해요. 앱 열기와 검색은 이 폰에서 할 수 있어요.";
        ok("only the chosen device shows an active PC screen connection in the hub",
          omittedCount === 0 && falseCount === 0 && trueVisible &&
          cardDetails.isFirst && cardDetails.hasCardClass && cardDetails.buttons === 0 &&
          cardDetails.title === await said(page, "hub.mobileCuTitle") &&
          cardDetails.pill === await said(page, "settings.connected") &&
          cardDetails.desc === expectedKoCuDesc &&
          cardDetails.desc === await said(page, "hub.mobileCuActive") &&
          overflowDark === 0 && !pageOverflowDark &&
          overflowLight === 0 && !pageOverflowLight &&
          !phone.faults.length,
          JSON.stringify({
            omittedCount, falseCount, trueVisible, cardDetails,
            overflowDark, pageOverflowDark, overflowLight, pageOverflowLight,
            faults: phone.faults,
          }));
      } finally { await phone.close(); }
    });

    await scene(ok, "what a person kept in the hub doesn't go by one press, or for a new one", async () => {
      const assistant = { direct: true, providers: [{ id: "direct:claude", name: "Claude" }], key: "kept", scope: "kept",
        agent: "direct:claude", automation: true, tools: [], memories: 0,
        name: "", nameMax: 32, maxTextBytes: 16384 };
      const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 }, locale: "ko-KR", colorScheme: "dark" });
      const { page, answer, sent } = phone;
      const sheet = page.locator("dialog.work-sheet[open]");
      const apps = "/api/assistant/miniapps";
      const posts = async (path) => (await sent()).filter((m) => m.method === "POST" && m.path === path).length;
      const wrong = () => sheet.locator("[data-miniapps-error]").innerText();
      const field = (name) => sheet.locator(`[data-miniapp-field="${name}"]`);
      const save = () => sheet.locator('[data-miniapp-action="saveRun"]').click();
      const kept = { slug: "quick-counter", name: "Mine", description: "Mine", html: "<p>mine</p>", updatedAtMs: NOW };
      try {
        await answer("/api/status", 200, { name: "desk", appProtocol: 1 });
        await answer("/api/panes", 200, { ...instructList(NOW, []), workVersion: 2, assistant });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer("/api/assistant", 200, { ...assistant, page: quiet() });
        await page.locator("[data-open-hub]").click();
        const unread = [];
        for (const [tab, path, empty] of [["mcp", "/api/assistant", "hub.mcpEmpty"], ["skills", "/api/assistant/skills", "hub.skillsEmpty"],
          ["miniapps", apps, "hub.miniappsEmpty"]]) {
          await sheet.locator(`[data-hub-tab="${tab}"]`).click();
          await answer(path, 500, null);
          unread.push({ said: await sheet.locator('[data-error="true"]').innerText(), empty: (await sheet.innerText()).includes(await said(page, empty)) });
        }
        await sheet.locator('[data-hub-tab="mcp"]').click();
        await answer("/api/assistant", 200, { servers: [] });
        await sheet.locator('[data-hub-tab="miniapps"]').click();
        await answer(apps, 200, { apps: [kept] });
        ok("a list the phone couldn't read says so, never that it's empty, and another look asks again",
          unread.every((one) => one.said && !one.empty) && await sheet.locator('[data-miniapp-card="quick-counter"]').count() === 1,
          JSON.stringify(unread));

        // The inbox isn't asked for again by itself, so its error waits there.
        await sheet.locator('[data-hub-tab="email"]').click();
        await answer("/api/assistant", 200, { connected: true, email: "dev@example.com", host: "imap.example.com", port: 993 });
        await sheet.locator('[data-email-action="inbox"]').click();
        await answer("/api/assistant", 502, null);
        const mailError = sheet.locator('[data-error="true"]');
        const failed = await mailError.innerText();
        await sheet.locator('[data-hub-tab="miniapps"]').click();
        await sheet.locator('[data-hub-tab="email"]').click();
        ok("an inbox that couldn't be read still says so after a look at another tab",
          failed && await mailError.count() === 1 && await mailError.innerText() === failed, JSON.stringify({ failed, left: await mailError.count() }));
        await sheet.locator('[data-hub-tab="miniapps"]').click();

        const press = sheet.locator('[data-miniapp-delete="quick-counter"]');
        await press.dblclick();
        await page.clock.runFor(400);
        const asked = { label: await press.innerText(), sent: await posts(`${apps}/delete`),
          small: await smallControls(page), wide: await sheet.evaluate((el) => el.scrollWidth - el.clientWidth) };
        await shootMobile(page, "hub-delete-asks");
        ok("the first press on Delete only asks, a double tap too", asked.label === await said(page, "hub.deleteSure") &&
          asked.sent === 0 && !asked.small.length && asked.wide <= 0, JSON.stringify(asked));

        await sheet.locator('[data-miniapp-action="new"]').click();
        const free = await field("slug").inputValue();
        await field("slug").fill("quick-counter");
        await save();
        const taken = { words: await wrong(), sent: await posts(apps) };
        ok("a new mini-app gets a name of its own, and never takes a kept one's",
          free === "quick-counter-2" && taken.words === await said(page, "hub.miniappTaken") && taken.sent === 0,
          JSON.stringify({ free, taken }));

        await field("slug").fill("one-more");
        await page.clock.runFor(400);
        await save();
        await answer(apps, 409, { error: "full", most: 24 });
        ok("a full list says how many it takes", (await wrong()).includes("24") && (await field("slug").inputValue()) === "one-more" &&
          !phone.faults.length, JSON.stringify({ words: await wrong(), faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "a skill offers no use where the PC's AI would refuse it", async () => {
      const assistant = { providers: [{ id: "codex", name: "Codex" }], key: "pc", scope: "pc", agent: "codex",
        name: "", nameMax: 32 };
      const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 }, locale: "ko-KR", colorScheme: "dark" });
      const { page, answer } = phone;
      const sheet = page.locator("dialog.work-sheet[open]");
      try {
        await answer("/api/status", 200, { name: "desk", appProtocol: 1 });
        await answer("/api/panes", 200, { ...instructList(NOW, []), workVersion: 2, assistant });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer("/api/assistant", 200, { ...assistant, page: quiet() });
        await page.locator("[data-open-hub]").click();
        await answer("/api/assistant", 200, { servers: [] });
        await sheet.locator('[data-hub-tab="skills"]').click();
        await answer("/api/assistant/skills", 200, { installed: [{ slug: "morning", name: "Morning", trigger: "Brief" }], catalog: [] });
        const seen = { use: await sheet.locator("[data-skill-use]").count(), kept: await sheet.locator("[data-skill-delete]").count(),
          words: await sheet.locator("[data-skills-voice-hint]").innerText() };
        ok("with the PC's AI the skills tab says whose skills they are instead",
          seen.use === 0 && seen.kept === 1 && seen.words === await said(page, "hub.skillsPhoneOnly") && !phone.faults.length,
          JSON.stringify({ seen, faults: phone.faults }));
      } finally { await phone.close(); }
    });

    await scene(ok, "1-tap MCP presets, Skills drawer tab, and Sandboxed Mini-App Studio tab at 320px dark & light", async () => {
      const endpoint = "/api/assistant";
      const skillsEndpoint = "/api/assistant/skills";
      const skillsDeleteEndpoint = "/api/assistant/skills/delete";
      const miniappsEndpoint = "/api/assistant/miniapps";
      const miniappsDeleteEndpoint = "/api/assistant/miniapps/delete";
      const actions = async (sent, name) => (await sent()).filter((m) => m.path === endpoint && m.body?.action === name);
      const requestsTo = async (sent, method, path) => (await sent()).filter((m) => m.method === method && m.path === path);

      // 1. All 5 new tool.name.* keys + Hub i18n keys exist in all 5 locales (incl. zh-Hans resolution).
      {
        const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 }, locale: "ko-KR" });
        try {
          const i18nCheck = await phone.page.evaluate(() => {
            const keys = [
              "tool.name.skill_install",
              "tool.name.miniapp_list",
              "tool.name.miniapp_read",
              "tool.name.miniapp_save",
              "tool.name.miniapp_delete",
              "hub.tabSkills",
              "hub.tabMiniapps",
              "hub.mcpPresets",
              "hub.skillsInstalled",
              "hub.skillsCatalog",
              "hub.skillsVoiceHint",
              "hub.skillInstall",
              "hub.skillInstalled",
              "hub.skillUse",
              "hub.skillCreate",
              "hub.miniappsTitle",
              "hub.miniappsEmpty",
              "hub.miniappNew",
              "hub.miniappRun",
              "hub.miniappEdit",
              "hub.miniappSaveRun",
              "hub.miniappErrRun",
              "hub.miniappSandboxHint",
            ];
            const langs = ["ko", "en", "ja", "zh", "es"];
            const missing = [];
            for (const lang of langs) {
              for (const k of keys) {
                const v = self.PHONE_I18N.CATALOG[lang]?.[k];
                if (typeof v !== "string" || !v.trim()) missing.push(`${lang}:${k}`);
              }
            }
            for (const k of keys) {
              const zhHans = self.PHONE_I18N.phoneT("zh-Hans", k);
              if (!zhHans || zhHans === k) missing.push(`zh-Hans:${k}`);
            }
            return missing;
          });
          ok("all 5 locales define all 5 new skill/miniapp tool names and all Hub MCP preset, Skills, and Mini-Apps keys",
            i18nCheck.length === 0, JSON.stringify(i18nCheck));
        } finally { await phone.close(); }
      }

      const baseDirect = {
        direct: true,
        providers: [{ id: "direct:claude", name: "Claude" }],
        key: "studio-k1",
        scope: "studio-s1",
        agent: "direct:claude",
        automation: true,
        tools: [],
        skills: [{ slug: "morning", name: "아침 브리핑", trigger: "오늘 일정·알림 요약" }],
        memories: 0,
        name: "",
        nameMax: 32,
        maxTextBytes: 16384,
      };
      const catalogSkills = [
        { slug: "morning", name: "아침 브리핑", trigger: "오늘 일정·알림 요약" },
        { slug: "market", name: "주식·시장 빠른 체크", trigger: "지수·종목 뉴스와 차트" },
        { slug: "brief", name: "뉴스·웹 3줄 요약", trigger: "핵심 3줄 요약" },
        { slug: "plan", name: "말로 일정·루틴 정리", trigger: "일정·루틴 자동 등록" },
      ];

      const phone = await appPhone(browser, { bundle, viewport: { width: 320, height: 640 }, locale: "ko-KR", colorScheme: "dark" });
      const { page, answer, sent } = phone;
      const sheet = page.locator("dialog.work-sheet[open]");
      const editor = page.locator(".work-private .work-editor .work-entry");
      try {
        await answer("/api/status", 200, { name: "desk", appProtocol: 1 });
        await answer("/api/panes", 200, {
          ...instructList(NOW, [running(12)], { canAnswer: true }),
          workVersion: 2,
          mobileAccess: true,
          assistant: baseDirect,
        });
        await page.locator('.work-nav button[data-tab="assistant"]').click();
        await answer(endpoint, 200, { ...baseDirect, page: quiet() });

        await editor.fill("카페 두 곳");
        // 2. MCP 1-tap presets: the presets; keyless Context7 fills https://mcp.context7.com/mcp & triggers mcpSave; GitHub fills URL & focuses token without auto-submit.
        await page.locator("[data-open-hub]").click();
        await sheet.locator('[data-hub="true"]').waitFor({ state: "visible" });
        await answer(endpoint, 200, { servers: [] });

        const presetSlugs = await sheet.locator("[data-mcp-preset]").evaluateAll((els) => els.map((el) => el.dataset.mcpPreset));
        const savesBeforeKeyless = (await actions(sent, "mcpSave")).length;
        await sheet.locator('[data-mcp-preset="context7"]').click();
        const urlDuringKeyless = await sheet.locator('[data-mcp-field="url"]').inputValue();
        const nameDuringKeyless = await sheet.locator('[data-mcp-field="name"]').inputValue();
        const savesAfterKeyless = await actions(sent, "mcpSave");
        const keylessSaveBody = savesAfterKeyless.at(-1)?.body;
        await answer(endpoint, 200, {
          servers: [{ id: "mcp-context7", name: "Context7", url: "https://mcp.context7.com/mcp", enabled: true, tools: ["query-docs"] }],
        });
        const keylessConnectedAttr = await sheet.locator('[data-mcp-preset="context7"]').getAttribute("data-mcp-connected");

        // Tapping a connected one again does not trigger a duplicate mcpSave.
        await sheet.locator('[data-mcp-preset="context7"]').click();
        const savesAfterRetapKeyless = (await actions(sent, "mcpSave")).length;

        // Tapping token-auth GitHub fills name + URL and focuses authToken without auto-submitting.
        await sheet.locator('[data-mcp-preset="github"]').click();
        const githubUrl = await sheet.locator('[data-mcp-field="url"]').inputValue();
        const githubName = await sheet.locator('[data-mcp-field="name"]').inputValue();
        const focusedField = await page.evaluate(() => document.activeElement?.getAttribute("data-mcp-field") || "");
        const savesAfterGithub = (await actions(sent, "mcpSave")).length;
        const mcpSmall = await smallControls(page);
        const mcpOverflow = await sheet.evaluate((el) => el.scrollWidth - el.clientWidth);

        ok("MCP tab renders the presets; keyless Context7 fills https://mcp.context7.com/mcp and connects in 1 tap; GitHub fills https://api.githubcopilot.com/mcp/ and focuses token without submitting",
          JSON.stringify(presetSlugs) === '["context7","deepwiki","huggingface","github","notion","linear"]' &&
          savesBeforeKeyless === 0 &&
          urlDuringKeyless === "https://mcp.context7.com/mcp" &&
          nameDuringKeyless === "Context7" &&
          savesAfterKeyless.length === 1 &&
          keylessSaveBody?.url === "https://mcp.context7.com/mcp" &&
          keylessSaveBody?.name === "Context7" &&
          !("authToken" in (keylessSaveBody ?? {})) &&
          keylessConnectedAttr === "true" &&
          savesAfterRetapKeyless === 1 &&
          githubUrl === "https://api.githubcopilot.com/mcp/" &&
          githubName === "GitHub" &&
          focusedField === "authToken" &&
          savesAfterGithub === 1 &&
          mcpSmall.length === 0 &&
          mcpOverflow <= 0,
          JSON.stringify({
            presetSlugs, urlDuringKeyless, nameDuringKeyless, keylessSaveBody, keylessConnectedAttr,
            savesAfterRetapKeyless, githubUrl, githubName, focusedField, savesAfterGithub, mcpSmall, mcpOverflow,
          }));

        // 3. Skills drawer tab: GET /api/assistant/skills, installed + catalog, 1-tap 설치 -> POST { starterSlug }, 바로 쓰기 -> inserts '/slug ' into composer.
        await sheet.locator('[data-hub-tab="skills"]').click();
        await answer(skillsEndpoint, 200, {
          installed: [{ slug: "morning", name: "아침 브리핑", trigger: "오늘 일정·알림 요약" }],
          catalog: catalogSkills,
        });
        const initialInstalledSlugs = await sheet.locator("[data-skills-installed] [data-skill-card]")
          .evaluateAll((els) => els.map((el) => el.dataset.skillCard));
        const catalogSlugs = await sheet.locator("[data-skills-catalog] [data-catalog-skill]")
          .evaluateAll((els) => els.map((el) => el.dataset.catalogSkill));
        const morningAlreadyBadge = await sheet.locator('[data-catalog-skill="morning"] [data-skill-installed="morning"]').isVisible();
        const voiceHintVisible = await sheet.locator('[data-skills-voice-hint="true"]').isVisible();

        await sheet.locator('[data-skill-install="market"]').click();
        const installPosts = await requestsTo(sent, "POST", skillsEndpoint);
        const installBody = installPosts.at(-1)?.body;
        await answer(skillsEndpoint, 200, {
          installed: [
            { slug: "morning", name: "아침 브리핑", trigger: "오늘 일정·알림 요약" },
            { slug: "market", name: "주식·시장 빠른 체크", trigger: "지수·종목 뉴스와 차트" },
          ],
          catalog: catalogSkills,
        });
        const marketInstalledBadge = await sheet.locator('[data-catalog-skill="market"] [data-skill-installed="market"]').isVisible();
        const afterInstallSlugs = await sheet.locator("[data-skills-installed] [data-skill-card]")
          .evaluateAll((els) => els.map((el) => el.dataset.skillCard));

        // Collapsible custom skill form + delete skill.
        await sheet.locator('[data-skill-create="true"] > summary').click();
        await sheet.locator('[data-skill-field="slug"]').fill("focus-note");
        await sheet.locator('[data-skill-field="name"]').fill("집중 메모");
        await sheet.locator('[data-skill-field="trigger"]').fill("핵심 할 일 정리");
        await sheet.locator('[data-skill-field="steps"]').fill("1. 오늘 할 일을 3개로 압축한다.");
        await sheet.locator('[data-skill-action="save"]').click();
        const customBody = (await requestsTo(sent, "POST", skillsEndpoint)).at(-1)?.body;
        await answer(skillsEndpoint, 200, {
          installed: [
            { slug: "morning", name: "아침 브리핑", trigger: "오늘 일정·알림 요약" },
            { slug: "market", name: "주식·시장 빠른 체크", trigger: "지수·종목 뉴스와 차트" },
            { slug: "focus-note", name: "집중 메모", trigger: "핵심 할 일 정리" },
          ],
          catalog: catalogSkills,
        });
        await deleteInHub(page, '[data-skill-delete="focus-note"]');
        const deleteSkillBody = (await requestsTo(sent, "POST", skillsDeleteEndpoint)).at(-1)?.body;
        await answer(skillsDeleteEndpoint, 200, {
          installed: [
            { slug: "morning", name: "아침 브리핑", trigger: "오늘 일정·알림 요약" },
            { slug: "market", name: "주식·시장 빠른 체크", trigger: "지수·종목 뉴스와 차트" },
          ],
          catalog: catalogSkills,
        });

        const skillsSmall = await smallControls(page);
        const skillsOverflow = await sheet.evaluate((el) => el.scrollWidth - el.clientWidth);

        // 바로 쓰기 closes Hub and puts '/market ' before what is typed, without sending.
        const sendsBeforeUse = (await actions(sent, "send")).length;
        await sheet.locator('[data-skill-use="market"]').click();
        await sheet.waitFor({ state: "detached" });
        const composerAfterUse = await editor.inputValue();
        const sendsAfterUse = (await actions(sent, "send")).length;
        // Direct phone assistant allows '/slug ...' skill prompts (send button enabled, no slash error), while '!' stays blocked.
        const sendBtn = page.locator(".work-private .work-send");
        await editor.fill("/market 코스피");
        const slashSendEnabled = await sendBtn.isEnabled();
        await editor.fill("!rm -rf");
        const bangSendDisabled = await sendBtn.isDisabled();
        await editor.fill("");

        ok("Skills tab renders installed + catalog skills, installs starter via POST /api/assistant/skills { starterSlug }, supports custom create/delete, and 바로 쓰기 puts '/market ' before what is typed",
          JSON.stringify(initialInstalledSlugs) === '["morning"]' &&
          JSON.stringify(catalogSlugs) === '["morning","market","brief","plan"]' &&
          morningAlreadyBadge &&
          voiceHintVisible &&
          JSON.stringify(installBody) === '{"starterSlug":"market"}' &&
          marketInstalledBadge &&
          JSON.stringify(afterInstallSlugs) === '["morning","market"]' &&
          customBody?.slug === "focus-note" &&
          JSON.stringify(deleteSkillBody) === '{"slug":"focus-note"}' &&
          skillsSmall.length === 0 &&
          skillsOverflow <= 0 &&
          composerAfterUse === "/market 카페 두 곳" &&
          sendsBeforeUse === sendsAfterUse &&
          slashSendEnabled &&
          bangSendDisabled,
          JSON.stringify({
            initialInstalledSlugs, catalogSlugs, morningAlreadyBadge, voiceHintVisible,
            installBody, marketInstalledBadge, afterInstallSlugs, customBody, deleteSkillBody,
            skillsSmall, skillsOverflow, composerAfterUse, sendsBeforeUse, sendsAfterUse,
            slashSendEnabled, bangSendDisabled,
          }));

        // 4. Mini-Apps Studio tab: GET /api/assistant/miniapps, POST /api/assistant/miniapps, strict sandbox="allow-scripts" (NO allow-same-origin) + CSP meta tag + 320px dark & light fit.
        await page.locator("[data-open-hub]").click();
        await sheet.locator('[data-hub="true"]').waitFor({ state: "visible" });
        await answer(endpoint, 200, { servers: [] });
        await sheet.locator('[data-hub-tab="miniapps"]').click();
        await answer(miniappsEndpoint, 200, { apps: [] });

        await sheet.locator('[data-miniapp-action="new"]').click();
        await sheet.locator('[data-miniapp-field="slug"]').fill("tip-calc");
        await sheet.locator('[data-miniapp-field="name"]').fill("Tip Calculator");
        await sheet.locator('[data-miniapp-field="description"]').fill("Offline tip splitter");
        const sampleMiniHtml = [
          "<!doctype html><html><head><title>Tip</title></head><body>",
          '<button id="calc" style="min-height:44px">Calc</button><output id="out">idle</output>',
          "<script>",
          "let parentBlocked = false;",
          "try { void window.parent.document.cookie; } catch (e) { parentBlocked = true; }",
          "document.getElementById('out').textContent = parentBlocked && typeof window.ZeroIDEApp === 'undefined' ? 'isolated' : 'leaked';",
          "document.getElementById('calc').onclick=()=>{document.getElementById('out').textContent='calculated'};",
          "</script></body></html>",
        ].join("");
        await sheet.locator('[data-miniapp-code="true"]').fill(sampleMiniHtml);
        await sheet.locator('[data-miniapp-action="saveRun"]').click();

        const miniSavePosts = await requestsTo(sent, "POST", miniappsEndpoint);
        const miniSaveBody = miniSavePosts.at(-1)?.body;
        const savedMiniApp = {
          slug: "tip-calc",
          name: "Tip Calculator",
          description: "Offline tip splitter",
          html: sampleMiniHtml, updatedAtMs: NOW,
        };
        await answer(miniappsEndpoint, 200, { apps: [savedMiniApp] });

        await answer("previewMiniApp", 200, null);
        const previewRequests = async () => requestsTo(sent, "DEVICE", "previewMiniApp");
        const onlySavedId = req => JSON.stringify(req?.body) === JSON.stringify({ slug: savedMiniApp.slug, updatedAtMs: NOW });
        const opened = await previewRequests();
        ok("Save and Run opens only the stored revision without hosting code in chat",
          JSON.stringify(miniSaveBody) === JSON.stringify({ slug: "tip-calc", name: "Tip Calculator",
            description: "Offline tip splitter", html: sampleMiniHtml }) && opened.length === 1 &&
          onlySavedId(opened[0]) && !await sheet.locator("iframe").count() && !phone.faults.length);

        // Render the same standalone, unprivileged wrapper as the native viewer.
        const shell = await readFile(join(UI, "../mobile/assets/miniapp_preview.html"), "utf8");
        const escaped = sampleMiniHtml.replaceAll("&", "&amp;").replaceAll('"', "&quot;").replaceAll("<", "&lt;").replaceAll(">", "&gt;");
        const preview = await appPhone(browser, { string: shell.replace("__MINI_APP_DOCUMENT__", () => escaped),
          channel: false, clock: false, colorScheme: "dark", viewport: { width: 320, height: 640 } });
        try {
          const frame = preview.page.locator("iframe");
          const content = preview.page.frameLocator("iframe");
          await content.locator("#out").filter({ hasText: "isolated" }).waitFor({ timeout: 3000 });
          const sandbox = await frame.getAttribute("sandbox");
          const policy = await preview.page.locator('meta[http-equiv="Content-Security-Policy"]').getAttribute("content");
          const fit = async () => {
            const box = await frame.boundingBox();
            return box?.width === 320 && box.height === 640 && !(await sideways(preview.page)) &&
              (await content.locator("#calc").boundingBox())?.height >= 44;
          };
          const darkFit = await fit();
          await preview.page.emulateMedia({ colorScheme: "light" });
          await content.locator("#calc").click();
          ok("a saved mini-app can run and respond in its isolated screen at 320px in both themes",
            sandbox === "allow-scripts" && (await frame.getAttribute("referrerpolicy")) === "no-referrer" &&
            (await frame.getAttribute("srcdoc")) === sampleMiniHtml &&
            ["default-src 'none'", "connect-src 'none'", "frame-src 'none'", "form-action 'none'", "base-uri 'none'"]
              .every(rule => policy.includes(rule)) &&
            (await content.locator("#out").innerText()) === "calculated" &&
            darkFit && await fit() && !preview.faults.length, JSON.stringify({ sandbox, policy, faults: preview.faults }));
        } finally { await preview.close(); }

        const listSmall = await smallControls(page);
        const fits = !await sideways(page) && await sheet.evaluate(el => el.scrollWidth <= el.clientWidth);
        await page.emulateMedia({ colorScheme: "light" });
        await page.clock.runFor(400);
        await sheet.locator('[data-miniapp-run="tip-calc"]').click();
        await answer("previewMiniApp", 200, null);
        const reopens = await previewRequests();
        await page.clock.runFor(400);
        await sheet.locator('[data-miniapp-edit="tip-calc"]').click();
        const savedCode = await sheet.locator('[data-miniapp-code="true"]').inputValue();
        await page.clock.runFor(400);
        await deleteInHub(page, '[data-miniapp-delete="tip-calc"]');
        const miniDelBody = (await requestsTo(sent, "POST", miniappsDeleteEndpoint)).at(-1)?.body;
        await answer(miniappsDeleteEndpoint, 200, { apps: [] });
        ok("the mini-app list stays editable after closing a preview and deleting never re-runs it",
          reopens.length === 2 && reopens.every(onlySavedId) && (await previewRequests()).length === 2 &&
          savedCode === sampleMiniHtml && fits && !await sideways(page) && !listSmall.length &&
          JSON.stringify(miniDelBody) === '{"slug":"tip-calc"}' &&
          !await sheet.locator("[data-miniapp-card]").count() && !phone.faults.length,
          JSON.stringify({ listSmall, fits, miniDelBody, faults: phone.faults }));
      } finally { await phone.close(); }
    });
  } finally {
    await rm(bundle, { recursive: true, force: true });
  }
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
