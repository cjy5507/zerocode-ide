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
  "takeAntigravityLogin",
  "stopAntigravityLoginPoll",
  "maybePollAntigravityLogin",
  "pollAntigravityLogin",
  "startAntigravityLogin",
  "completeAntigravityLogin",
  "cancelAntigravityLogin",
  "setSettingsOpen",
].map((name) => extractFn(settingsSrc, name));

const underwaySrc = settingsSrc.match(/^const ANTIGRAVITY_LOGIN_UNDERWAY = .*;$/m)?.[0];
assert.ok(underwaySrc, "the phases of a sign-in under way must be named in ui/shell-settings.js");

const visibilityListenerSrc = settingsSrc.match(
  /^document\.addEventListener\("visibilitychange", \(\) => \{.*?^\}\);/ms,
)?.[0];
assert.ok(visibilityListenerSrc, "visibilitychange listener must exist in ui/shell-settings.js");

function makeContext({ docHidden = false, settingsHidden = false, customInvoke = null } = {}) {
  const invokes = [];
  const intervals = [];
  let nextTimerId = 1;
  const cleared = [];
  const elements = new Map();
  const visibilityListeners = [];
  const agy = { state: { adding: false } };
  const reread = [];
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
  const document = {
    hidden: docHidden,
    get visibilityState() { return this.hidden ? "hidden" : "visible"; },
    activeElement: null,
    addEventListener(type, cb) {
      if (type === "visibilitychange") visibilityListeners.push(cb);
    },
  };

  const context = vm.createContext({
    HTMLElement: class {},
    Promise,
    document,
    settingsView,
    autoView: { hidden: true },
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
    antigravityLoginPollInFlight: false,
    antigravityLoginSeq: 0,
    antigravityLoginState: null,
    el,
    handNow: () => "hand",
    showError() {},
    accountProvider: () => agy,
    paintAccounts() {},
    paintAntigravityLoginPanel() {},
    readAccounts: async () => { reread.push("list"); },
    accountLoginMoved: () => { reread.push("moved"); },
    refreshAutomations: async () => {},
    closePalette() {},
    setAutoOpen() {},
    setSpaceOpen() {},
    refreshSettingsSnapshot: async () => {},
    paintSettingsKeys() {},
    paintLocalePicker() {},
    paintThemePicker() {},
    paintTermPrefs() {},
    invalidateSettingsSearchIndex() {},
    invalidateRealPhonePaint() {},
    paintSettingsSearch() {},
    syncSettingsKeepsPlace() {},
    leaveDesignPage() {},
    paintNavCurrent() {},
    invoke: (cmd, args) => {
      invokes.push({ cmd, args });
      if (customInvoke) return customInvoke(cmd, args);
      if (cmd === "antigravity_login_start") {
        return Promise.resolve({ phase: "waiting", flow_id: "flow-1" });
      }
      if (cmd === "antigravity_login_status") {
        return Promise.resolve({ phase: "waiting", flow_id: "flow-1" });
      }
      if (cmd === "antigravity_login_cancel") {
        return Promise.resolve({ phase: "cancelled" });
      }
      return Promise.resolve(null);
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

  vm.runInContext(underwaySrc, context);
  for (const fn of fns) vm.runInContext(fn, context);
  vm.runInContext(visibilityListenerSrc, context);
  return { context, invokes, intervals, cleared, document, settingsView, visibilityListeners, agy, reread };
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

  intervals[0].cb();
  await Promise.resolve();
  assert.equal(pollCount(), 1, "polls while visible");

  settingsView.hidden = true;
  intervals[0].cb();
  await Promise.resolve();
  assert.equal(pollCount(), 1, "skips poll while settingsView.hidden is true");
  assert.equal(cleared.length, 0, "does not clear timer while settings are hidden");

  settingsView.hidden = false;
  document.hidden = true;
  intervals[0].cb();
  await Promise.resolve();
  assert.equal(pollCount(), 1, "skips poll while document.hidden is true");
  assert.equal(cleared.length, 0, "does not clear timer while document is hidden");
});

test("reopening settings polls only when transitioning from closed and document is visible", async () => {
  const { context, invokes, document, settingsView } = makeContext({
    docHidden: false,
    settingsHidden: false,
  });

  await context.startAntigravityLogin();
  const pollCount = () => invokes.filter((c) => c.cmd === "antigravity_login_status").length;

  // Already open -> setSettingsOpen(true) does not trigger a redundant poll.
  context.setSettingsOpen(true);
  await Promise.resolve();
  assert.equal(pollCount(), 0, "calling setSettingsOpen(true) while already open skips poll");

  // Closed, then reopened while document is hidden -> skips poll.
  context.setSettingsOpen(false);
  document.hidden = true;
  context.setSettingsOpen(true);
  await Promise.resolve();
  assert.equal(pollCount(), 0, "reopening settings while document.hidden is true skips poll");

  // Closed, then reopened while document is visible -> polls once.
  context.setSettingsOpen(false);
  document.hidden = false;
  context.setSettingsOpen(true);
  await Promise.resolve();
  assert.equal(settingsView.hidden, false);
  assert.equal(pollCount(), 1, "reopening settings while visible triggers an immediate poll");
});

test("visibilitychange back to visible polls immediately when settings are open and timer is active", async () => {
  const { context, invokes, document, visibilityListeners } = makeContext({
    docHidden: false,
    settingsHidden: false,
  });

  await context.startAntigravityLogin();
  const pollCount = () => invokes.filter((c) => c.cmd === "antigravity_login_status").length;

  document.hidden = true;
  for (const cb of visibilityListeners) cb();
  await Promise.resolve();
  assert.equal(pollCount(), 0, "becoming hidden does not poll");

  document.hidden = false;
  for (const cb of visibilityListeners) cb();
  await Promise.resolve();
  assert.equal(pollCount(), 1, "returning to visible polls immediately when settings are open");
});

test("in-flight poll deduplicates concurrent ticks and late out-of-order response cannot overwrite cancel/complete", async () => {
  const deferredStatuses = [];
  const { context, invokes, intervals } = makeContext({
    docHidden: false,
    settingsHidden: false,
    customInvoke: (cmd) => {
      if (cmd === "antigravity_login_start") {
        return Promise.resolve({ phase: "waiting", flow_id: "flow-1" });
      }
      if (cmd === "antigravity_login_status") {
        return new Promise((resolve) => deferredStatuses.push(resolve));
      }
      if (cmd === "antigravity_login_cancel") {
        return Promise.resolve({ phase: "cancelled" });
      }
      return Promise.resolve(null);
    },
  });

  await context.startAntigravityLogin();
  const pollCount = () => invokes.filter((c) => c.cmd === "antigravity_login_status").length;

  // First tick starts a status poll; second tick while in flight must NOT send a duplicate IPC.
  intervals[0].cb();
  intervals[0].cb();
  assert.equal(pollCount(), 1, "in-flight poll suppresses duplicate concurrent status IPC");

  // User cancels login while the earlier status poll is still pending.
  await context.cancelAntigravityLogin();
  assert.equal(context.antigravityLoginState.phase, "cancelled");

  // Late response from the superseded poll arrives claiming "waiting".
  deferredStatuses[0]({ phase: "waiting", flow_id: "flow-1" });
  await Promise.resolve();
  await Promise.resolve();
  assert.equal(
    context.antigravityLoginState.phase,
    "cancelled",
    "stale status response from prior generation must not overwrite cancelled state",
  );
});

test("late completeAntigravityLogin response after cancel is discarded and double start keeps a single timer", async () => {
  const deferredStarts = [];
  const deferredCompletes = [];
  const { context, intervals } = makeContext({
    docHidden: false,
    settingsHidden: false,
    customInvoke: (cmd) => {
      if (cmd === "antigravity_login_start") {
        return new Promise((resolve) => deferredStarts.push(resolve));
      }
      if (cmd === "antigravity_login_complete") {
        return new Promise((resolve) => deferredCompletes.push(resolve));
      }
      if (cmd === "antigravity_login_cancel") {
        return Promise.resolve({ phase: "cancelled" });
      }
      return Promise.resolve(null);
    },
  });

  // Two overlapping startAntigravityLogin clicks -> only the newer start creates a timer.
  const s1 = context.startAntigravityLogin();
  const s2 = context.startAntigravityLogin();
  assert.equal(deferredStarts.length, 2);

  deferredStarts[1]({ phase: "waiting", flow_id: "flow-2" });
  await s2;
  deferredStarts[0]({ phase: "waiting", flow_id: "flow-1" });
  await s1;
  assert.equal(
    intervals.filter((item) => item.active).length,
    1,
    "overlapping startAntigravityLogin must never leave two active timers",
  );
  assert.equal(context.antigravityLoginState.flow_id, "flow-2");

  // Submit code, then cancel before complete returns -> late verifying response must be ignored.
  context.el("antigravity-login-code").value = "code-123";
  const completing = context.completeAntigravityLogin();
  assert.equal(deferredCompletes.length, 1);

  await context.cancelAntigravityLogin();
  assert.equal(context.antigravityLoginState.phase, "cancelled");
  assert.equal(intervals.filter((item) => item.active).length, 0);

  deferredCompletes[0]({ phase: "verifying", flow_id: "flow-2" });
  await completing;
  assert.equal(
    context.antigravityLoginState.phase,
    "cancelled",
    "late completeAntigravityLogin response after cancel must not revive login state",
  );
});

test("whichever answer says the login was saved, the poll ends, the card opens again and is read once", async () => {
  const saved = { phase: "signed_in", flow_id: "flow-1" };
  for (const road of ["status", "complete"]) {
    const { context, intervals, agy, reread } = makeContext({
      customInvoke: (cmd) => Promise.resolve(
        cmd === `antigravity_login_${road}` ? saved : { phase: "waiting", flow_id: "flow-1" },
      ),
    });
    await context.startAntigravityLogin();
    assert.equal(agy.state.adding, true, "the card is closed while the sign-in is out");
    context.el("antigravity-login-code").value = "code-123";
    await (road === "status" ? context.pollAntigravityLogin() : context.completeAntigravityLogin());
    assert.equal(agy.state.adding, false, `${road}: the card stays closed after the login was saved`);
    assert.equal(intervals.some((item) => item.active), false, `${road}: the poll outlived the sign-in`);
    assert.equal(context.el("antigravity-login-code").value, "", `${road}: a spent code stays in the field`);
    assert.deepEqual(reread, ["list", "moved"], `${road}: the card was not read again exactly once`);
  }
});
