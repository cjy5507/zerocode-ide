import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const settingsSrc = readFileSync(new URL("../shell-settings.js", import.meta.url), "utf8");

function extractFn(src, name) {
  const match = src.match(new RegExp(`^(?:async )?function ${name}\\(.*?^\\}`, "ms"));
  assert.ok(match, `${name} must exist in ui/shell-settings.js`);
  return match[0];
}

const fns = [
  "stopAntigravityLoginPoll",
  "pollAntigravityLogin",
  "startAntigravityLogin",
  "setSettingsOpen",
].map((name) => extractFn(settingsSrc, name));

function makeContext({ docHidden = false, settingsHidden = false } = {}) {
  const invokes = [];
  const intervals = [];
  let nextTimerId = 1;
  const cleared = [];
  const elements = new Map();
  const el = (id) => {
    if (!elements.has(id)) {
      elements.set(id, {
        value: "",
        hidden: false,
        replaceChildren() {},
        focus() {},
        scrollIntoView() {},
        closest() { return null; },
      });
    }
    return elements.get(id);
  };
  const settingsView = {
    hidden: settingsHidden,
    scrollTop: 0,
    contains() { return false; },
    focus() {},
  };
  const document = { hidden: docHidden, activeElement: null };

  const context = vm.createContext({
    HTMLElement: class {},
    document,
    settingsView,
    termFloat: { hidden: true },
    keySink: { focus() {} },
    PANE_OF: {},
    settingsPane: "usage",
    settingsSection: null,
    settingsReturnFocus: null,
    termScrollbackCustomRequested: false,
    termScrollbackCanonical: null,
    settingsKeysForcePaint: false,
    antigravityLoginPollTimer: null,
    antigravityLoginState: null,
    antigravityUsageEnabled: false,
    el,
    handNow: () => "hand",
    showError() {},
    paintAntigravityAccounts() {},
    refreshAntigravityAccounts: async () => {},
    refreshProviderUsage: async () => {},
    usageProvider: (id) => id,
    closePalette() {},
    setAutoOpen() {},
    setSpaceOpen() {},
    refreshSettingsSnapshot: async () => {},
    paintSettingsKeys() {},
    paintLocalePicker() {},
    paintThemePicker() {},
    paintTermPrefs() {},
    invalidateSettingsSearchIndex() {},
    paintSettingsSearch() {},
    syncSettingsKeepsPlace() {},
    leaveDesignPage() {},
    paintNavCurrent() {},
    invoke: async (cmd, args) => {
      invokes.push({ cmd, args });
      if (cmd === "antigravity_login_start") {
        return { phase: "waiting", flow_id: "flow-1" };
      }
      if (cmd === "antigravity_login_status") {
        return { phase: "waiting", flow_id: "flow-1" };
      }
      return null;
    },
    setInterval: (cb, ms) => {
      const id = nextTimerId++;
      intervals.push({ id, cb, ms, active: true });
      return id;
    },
    clearInterval: (id) => {
      cleared.push(id);
      const entry = intervals.find((item) => item.id === id);
      if (entry) entry.active = false;
    },
  });

  for (const fn of fns) vm.runInContext(fn, context);
  return { context, invokes, intervals, cleared, document, settingsView };
}

test("antigravityLoginPollTimer skips polling while document or settingsView is hidden without cancelling session", async () => {
  const { context, invokes, intervals, cleared, document, settingsView } = makeContext({
    docHidden: false,
    settingsHidden: false,
  });

  await context.startAntigravityLogin();
  assert.equal(intervals.length, 1);
  assert.equal(intervals[0].ms, 800);
  const pollCount = () => invokes.filter((c) => c.cmd === "antigravity_login_status").length;

  // Visible: interval fires poll.
  intervals[0].cb();
  await Promise.resolve();
  assert.equal(pollCount(), 1, "polls while visible");

  // Settings closed: interval skips poll and keeps timer alive.
  settingsView.hidden = true;
  intervals[0].cb();
  await Promise.resolve();
  assert.equal(pollCount(), 1, "skips poll while settingsView.hidden is true");
  assert.equal(cleared.length, 0, "does not clear timer while settings are hidden");

  // Document hidden while settings open: interval skips poll.
  settingsView.hidden = false;
  document.hidden = true;
  intervals[0].cb();
  await Promise.resolve();
  assert.equal(pollCount(), 1, "skips poll while document.hidden is true");
  assert.equal(cleared.length, 0, "does not clear timer while document is hidden");
});

test("reopening settings immediately polls antigravity login status when a poll timer is active", async () => {
  const { context, invokes, settingsView } = makeContext({
    docHidden: false,
    settingsHidden: false,
  });

  await context.startAntigravityLogin();
  const pollCount = () => invokes.filter((c) => c.cmd === "antigravity_login_status").length;

  context.setSettingsOpen(false);
  assert.equal(settingsView.hidden, true);
  assert.equal(pollCount(), 0);

  context.setSettingsOpen(true);
  await Promise.resolve();
  assert.equal(settingsView.hidden, false);
  assert.equal(pollCount(), 1, "reopening settings triggers an immediate login status poll");
});

test("opening settings does not poll antigravity login status when no login flow is active", async () => {
  const { context, invokes } = makeContext({
    docHidden: false,
    settingsHidden: true,
  });

  context.setSettingsOpen(true);
  await Promise.resolve();
  assert.equal(
    invokes.filter((c) => c.cmd === "antigravity_login_status").length,
    0,
    "no poll when antigravityLoginPollTimer is null",
  );
});
