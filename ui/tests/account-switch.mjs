// The Claude account switch, at the window's boundary (t-7538).
//
// Three contracts, each measured against the fixture's counters rather than
// against words on screen:
//
//   1. a manual switch touches NO pane — the old road queued every claude
//      pane and, for each one at `done`, launched a replacement and closed
//      the old shell (2026-09-24 21:2x: five workers `worker_died`). Here
//      seven panes stand (five working, one done, one waiting) and the
//      switch launches nothing and closes nothing.
//   2. `ask` proposes and applies only on the press, with the plan's own
//      token; `off` proposes nothing; `auto` applies once per token; a
//      `wait` decision says so and offers no button.
//   3. the window never moves a pane itself: the backend's answer names the
//      one walled pane it moved, and the window's launch/close counters
//      stay at zero.
//   4. (t-46106) every Claude pane says which account it runs as and that
//      account's share — the bar the default's, each sidebar row its own
//      login's — and a pane on another account says where it stands; a
//      switch's toast says what became of the panes in four counts.
export async function testAccountSwitch(browser, origin, standBackend, ok) {
  const page = await browser.newPage();
  await standBackend(page);
  await page.goto(`${origin}/index.html`);
  await page.waitForFunction(() => typeof BOUND !== "undefined" && BOUND.size > 0);

  const accounts = {
    accounts: [
      { id: "a-fixture", email: "a@example.test", label: "a@example.test", organization_type: "claude_max", signed_in: true, login_expired: false, added_at: 1, organization_uuid: "org-a", account_uuid: "acct-a" },
      { id: "b-fixture", email: "b@example.test", label: "b@example.test", organization_type: "claude_team", signed_in: true, login_expired: false, added_at: 2, organization_uuid: "org-b", account_uuid: "acct-b" },
    ],
    active: "a-fixture",
    can_add: true,
  };

  // ---- 1. a manual switch keeps working panes too --------------------
  const manual = await page.evaluate(async (accounts) => {
    window.__ACCOUNTS__ = accounts;
    accountProvider("claude").state.report = accounts;
    const terms = [];
    for (let at = 0; at < 7; at += 1) terms.push(await openTermTab({ placement: "tab", door: "terminal" }));
    const states = ["working", "working", "working", "working", "working", "done", "needs-attention"];
    terms.forEach((term, at) => {
      paneAgents.set(term, "claude");
      hookStates.set(term, states[at]);
      paneSessions.set(term, { session: { key: "session_id", id: `s-${term}` }, resumable: true });
    });
    window.__LAUNCHES__ = 0;
    window.__CLOSED__ = [];
    await pickAccount(accountProvider("claude"), "b-fixture");
    // The done pane's later turns end too — the old road's drain point.
    hookStates.set(terms[0], "done");
    hookStates.set(terms[5], "done");
    await new Promise((done) => setTimeout(done, 50));
    const said = {
      launches: window.__LAUNCHES__,
      closed: window.__CLOSED__.length,
      active: accountProvider("claude").state.report.active,
      queue: typeof accountHandoffQueue,
      panes: terms.filter((term) => paneAgents.get(term) === "claude").length,
    };
    for (const term of terms) {
      const tab = tabOfTerm(term);
      if (tab) dropTab(tab.id);
      dropTermView(term);
      hookStates.delete(term);
      paneAgents.delete(term);
      paneSessions.delete(term);
    }
    return said;
  }, accounts);
  ok(
    "a manual switch moves no pane from the window: seven claude panes, a switch, and not one launch or close from the window — following the default is the backend's road (t-46106)",
    manual.launches === 0 && manual.closed === 0 && manual.active === "b-fixture" &&
      manual.queue === "undefined" && manual.panes === 7,
    JSON.stringify(manual),
  );

  // ---- 2. ask / off / auto / wait -------------------------------------
  const plan = (mode, decision, token, extra = {}) => ({
    accounts: [
      { id: "a-fixture", organization_type: "claude_max", active: true,
        usage: { provider: "claude", session: { used_percent: 95, window_minutes: 300, resets_at: Date.now() + 3_600_000 }, weekly: { used_percent: 96, window_minutes: 10080, resets_at: Date.now() + 6 * 86_400_000 }, fable_weekly: null, updated_at: Date.now(), error: null, status: "ok", account: "a-fixture" },
        fetching: false },
      { id: "b-fixture", organization_type: "claude_team", active: false,
        usage: { provider: "claude", session: { used_percent: 10, window_minutes: 300, resets_at: Date.now() + 3_600_000 }, weekly: { used_percent: 20, window_minutes: 10080, resets_at: Date.now() + 6 * 86_400_000 }, fable_weekly: null, updated_at: Date.now(), error: null, status: "ok", account: "b-fixture" },
        fetching: false },
    ],
    plan: {
      mode,
      active: "a-fixture",
      decision,
      landing: decision.kind === "switch" ? decision.to : "a-fixture",
      fitness: [
        { id: "a-fixture", room_percent: 4, unfit: null, next_reset_ms: Date.now() + 3_600_000 },
        { id: "b-fixture", room_percent: 80, unfit: null, next_reset_ms: null },
      ],
      next: { id: "b-fixture", room_percent: 80, unfit: null, next_reset_ms: null },
      walled: [{
        worker: "w-1", term: 4242, account: "a-fixture", model: "claude-opus-5-5", dispatch: "dp-1", generation: 1,
        verdict: decision.kind === "switch"
          ? { kind: "switch", from: "a-fixture", to: decision.to, reason: "walled" }
          : { kind: "stay", why: decision.why ?? "off" },
      }],
      last_switch_ms: extra.lastSwitchMs ?? null,
      cooldown_until_ms: extra.cooldownUntilMs ?? null,
      failed_recently: [],
      picked_at_ms: extra.pickedAtMs ?? null,
      token,
      now_ms: Date.now(),
    },
    sent: 0,
    fetching: false,
  });
  const switching = { kind: "switch", from: "a-fixture", to: "b-fixture", reason: "walled" };
  // The backend makes a plan under the mode its settings hold, so a case that hands a plan over hands that mode with
  // it, the way a settings snapshot does, and then reads as the beat reads.
  await page.evaluate(() => {
    window.readClaudePlan = () => {
      const claude = accountProvider("claude");
      takeAutoSwitchMode(claude, window.__ACCOUNT_USAGE__.plan.mode);
      return refreshAccountUsage(claude);
    };
  });

  const asked = await page.evaluate(async ({ report }) => {
    window.__ACCOUNTS__ = { ...window.__ACCOUNTS__, active: "a-fixture" };
    accountProvider("claude").state.report = window.__ACCOUNTS__;
    window.__ACCOUNT_USAGE__ = report;
    window.__SWITCH_APPLIES__ = [];
    window.__SWITCH_APPLIED__ = {
      from: "a-fixture", to: "b-fixture", switched_default: true, default_ms: 3,
      panes: [{ worker: "w-1", from_term: 4242, to_term: 4243, ok: true, why: null, ms: 120 }],
      receipts: 2, total_ms: 130,
    };
    window.__LAUNCHES__ = 0;
    window.__CLOSED__ = [];
    showSettingsPane("provider-accounts");
    await readClaudePlan();
    const note = document.getElementById("account-switch-note");
    const button = document.getElementById("account-switch-now");
    // The same proposal read again offers no second notice.
    await readClaudePlan();
    const notices = [...document.querySelectorAll(".toast")]
      .filter((one) => one.querySelector(".toast-action") && one.textContent.includes("b…ture"));
    const before = {
      notices: notices.length,
      noticeSaid: notices[0]?.querySelector(".toast-text")?.textContent ?? "",
      noteShown: !note.hidden,
      buttonShown: !button.hidden,
      said: document.getElementById("account-switch-said").textContent,
      applies: window.__SWITCH_APPLIES__.length,
      gaugeB: document.querySelector('[data-account="b-fixture"]')?.textContent ?? "",
      gaugeA: document.querySelector('[data-account="a-fixture"]')?.textContent ?? "",
      next: document.getElementById("sb-claude-next").textContent,
      nextShown: !document.getElementById("sb-claude-next").hidden,
    };
    button.click();
    await new Promise((done) => setTimeout(done, 80));
    const applied = window.__SWITCH_APPLIES__[0] ?? null;
    return {
      before,
      applies: window.__SWITCH_APPLIES__.length,
      token: applied?.token ?? null,
      carried: Object.keys(applied ?? {}).sort().join(","),
      launches: window.__LAUNCHES__,
      closed: window.__CLOSED__.length,
      active: accountProvider("claude").state.report.active,
      toast: document.querySelector(".toast:last-of-type")?.textContent ?? "",
    };
  }, { report: plan("ask", switching, "tok-ask-1") });
  ok(
    "ask mode proposes with the plan's words — in the accounts pane and once as a notice with its button — and applies only on the press, by its token and nothing else (what the panes run is the backend's to read); the window launches and closes nothing",
    asked.before.noteShown && asked.before.buttonShown && asked.before.applies === 0 &&
      asked.before.said.includes("b…ture") &&
      asked.before.notices === 1 && asked.before.noticeSaid === asked.before.said &&
      asked.before.gaugeB.includes("10%") && asked.before.gaugeB.includes("80%") &&
      asked.before.gaugeA.includes("96%") &&
      asked.before.nextShown && asked.before.next.includes("b…ture") && asked.before.next.includes("80%") &&
      asked.applies === 1 && asked.token === "tok-ask-1" &&
      asked.carried === "token" &&
      asked.launches === 0 && asked.closed === 0,
    JSON.stringify(asked),
  );
  ok(
    "the new surfaces name an account by its plan type and its short id — no address and no whole id in the proposal or the bar, and no address in the gauge line",
    [asked.before.said, asked.before.next].every((words) => !words.includes("@") && !words.includes("b-fixture")) &&
      !asked.before.gaugeB.includes("@"),
    JSON.stringify(asked.before),
  );

  const off = await page.evaluate(async ({ report }) => {
    window.__ACCOUNT_USAGE__ = report;
    window.__SWITCH_APPLIES__ = [];
    await readClaudePlan();
    return {
      noteShown: !document.getElementById("account-switch-note").hidden,
      applies: window.__SWITCH_APPLIES__.length,
      next: document.getElementById("sb-claude-next").textContent,
    };
  }, { report: plan("off", { kind: "stay", why: "off" }, "tok-off-1") });
  ok(
    "off mode proposes nothing and applies nothing, and the bar still names the next account with its room",
    !off.noteShown && off.applies === 0 && off.next.includes("80%"),
    JSON.stringify(off),
  );

  const auto = await page.evaluate(async ({ report }) => {
    window.__ACCOUNT_USAGE__ = report;
    window.__SWITCH_APPLIES__ = [];
    window.__LAUNCHES__ = 0;
    window.__CLOSED__ = [];
    const hands = [];
    window.__IPC_LOG__ = (command, args, options) => {
      if (command === "claude_autoswitch_apply") hands.push(options?.headers?.["zerocode-hand"] ?? null);
    };
    await readClaudePlan();
    await new Promise((done) => setTimeout(done, 80));
    const once = window.__SWITCH_APPLIES__.length;
    // The same plan again — the same token — applies nothing more.
    await readClaudePlan();
    await new Promise((done) => setTimeout(done, 80));
    delete window.__IPC_LOG__;
    return {
      once,
      twice: window.__SWITCH_APPLIES__.length,
      hands,
      noteShown: !document.getElementById("account-switch-note").hidden,
      launches: window.__LAUNCHES__,
      closed: window.__CLOSED__.length,
    };
  }, { report: plan("auto", switching, "tok-auto-1") });
  ok(
    "auto mode applies the plan once per token without a press, proposes nothing, and the window still launches and closes nothing",
    auto.once === 1 && auto.twice === 1 && auto.hands.join() === "program" && !auto.noteShown &&
      auto.launches === 0 && auto.closed === 0,
    JSON.stringify(auto),
  );

  const waiting = await page.evaluate(async ({ report }) => {
    window.__ACCOUNT_USAGE__ = report;
    window.__SWITCH_APPLIES__ = [];
    await readClaudePlan();
    await new Promise((done) => setTimeout(done, 50));
    return {
      noteShown: !document.getElementById("account-switch-note").hidden,
      buttonShown: !document.getElementById("account-switch-now").hidden,
      said: document.getElementById("account-switch-said").textContent,
      applies: window.__SWITCH_APPLIES__.length,
      next: document.getElementById("sb-claude-next").textContent,
    };
  }, { report: plan("auto", { kind: "wait", until_ms: Date.now() + 300_000, minutes: 5 }, "tok-wait-1") });
  ok(
    "a wait decision is said with its minutes, offers no button and applies nothing — even under auto",
    waiting.noteShown && !waiting.buttonShown && waiting.said.includes("5") &&
      waiting.applies === 0 && waiting.next.includes("5"),
    JSON.stringify(waiting),
  );

  // The words the table says when it has no number to show: nobody to move
  // to, a switch resting, a reading that could not be trusted — each said,
  // never a 0% or an empty chip (astra C2).
  const words = await page.evaluate(async ({ none, cooling, unread }) => {
    const read = async (report) => {
      window.__ACCOUNT_USAGE__ = report;
      window.__SWITCH_APPLIES__ = [];
      await readClaudePlan();
      return {
        next: document.getElementById("sb-claude-next").textContent,
        shown: !document.getElementById("sb-claude-next").hidden,
        applies: window.__SWITCH_APPLIES__.length,
      };
    };
    const noneReport = { ...none, plan: { ...none.plan, next: null } };
    return {
      none: await read(noneReport),
      cooling: await read(cooling),
      unread: await read(unread),
    };
  }, {
    none: plan("ask", { kind: "stay", why: "no_candidate" }, "tok-none"),
    cooling: plan("auto", { kind: "stay", why: "cooldown" }, "tok-cool", {
      lastSwitchMs: Date.now() - 60_000, cooldownUntilMs: Date.now() + 4 * 60_000,
    }),
    unread: plan("ask", { kind: "stay", why: "unread" }, "tok-unread"),
  });
  ok(
    "no candidate, a resting switch and an unread gauge are each said in words, with nothing applied",
    words.none.shown && /없음|none|no next/i.test(words.none.next) && !/\d+%/.test(words.none.next) &&
      words.cooling.shown && /4/.test(words.cooling.next) && words.cooling.applies === 0 &&
      words.unread.shown && /읽지 못함|unread/i.test(words.unread.next) && words.unread.applies === 0,
    JSON.stringify(words),
  );

  // An account the person picked themselves (t-78096): past the warn line
  // the table leaves it until its wall — the bar and the accounts screen say
  // why, there is no button, and `auto` applies nothing.
  const picked = await page.evaluate(async ({ report }) => {
    window.__ACCOUNT_USAGE__ = report;
    window.__SWITCH_APPLIES__ = [];
    showSettingsPane("provider-accounts");
    await readClaudePlan();
    return {
      next: document.getElementById("sb-claude-next").textContent,
      noteShown: !document.getElementById("account-switch-note").hidden,
      buttonShown: !document.getElementById("account-switch-now").hidden,
      said: document.getElementById("account-switch-said").textContent,
      applies: window.__SWITCH_APPLIES__.length,
    };
  }, {
    report: plan("auto", { kind: "stay", why: "picked" }, "tok-picked", {
      pickedAtMs: Date.now() - 60_000,
    }),
  });
  ok(
    "an account the person picked is kept and said so: the bar and the accounts line say why, no button, nothing applied under auto (t-78096)",
    picked.noteShown && !picked.buttonShown && /고른|picked/i.test(picked.said) &&
      /고른|pick/i.test(picked.next) && picked.applies === 0,
    JSON.stringify(picked),
  );
  // 쉬운 말(t-80303 ④): 「벽」은 코드베이스 말이라 화면 문구에서 뺀다 — 한도라고 쓴다.
  ok(
    "the picked-account words say 한도, never 벽 (t-80303)",
    !/벽/.test(picked.said) && !/벽/.test(picked.next) && /한도/.test(picked.said) && /한도/.test(picked.next),
    JSON.stringify(picked),
  );
  // 상태 바(t-80303 ⑤): 고른 계정이 머무는 동안 「다음 B 80%」는 곧 옮긴다는 뜻으로
  // 읽히므로 서지 않는다 — 고른 조각 하나가 그 자리에 선다.
  ok(
    "while a picked account is kept the bar shows no 「다음 계정」 piece beside it (t-80303)",
    !/다음|next/i.test(picked.next) && !/80%/.test(picked.next) && /고른|pick/i.test(picked.next),
    JSON.stringify(picked),
  );

  // 고른 계정의 표시는 90% 아래에서도 보인다(t-80303 ⑥): 활성 계정 행이 「몇 시에 직접
  // 골랐고 한도까지 유지된다」고 말한다. 자동 전환이 꺼져 있거나 고른 적이 없으면 말하지 않는다.
  const pickedRow = await page.evaluate(async ({ asRoom, asOff, asNone }) => {
    const read = async (report) => {
      window.__ACCOUNT_USAGE__ = report;
      showSettingsPane("provider-accounts");
      await readClaudePlan();
      const gauge = (id) => document.querySelector(`.account-gauge[data-account="${id}"]`)?.textContent ?? "";
      return { active: gauge("a-fixture"), other: gauge("b-fixture") };
    };
    return { room: await read(asRoom), off: await read(asOff), none: await read(asNone) };
  }, {
    asRoom: plan("auto", { kind: "stay", why: "room" }, "tok-room", { pickedAtMs: Date.now() - 60_000 }),
    asOff: plan("off", { kind: "stay", why: "off" }, "tok-off-pick", { pickedAtMs: Date.now() - 60_000 }),
    asNone: plan("auto", { kind: "stay", why: "room" }, "tok-room-none"),
  });
  const pickedWords = /직접 고름|picked by you/i;
  ok(
    "a pick shows on the active row below the warn line, only there, only while the switch is on (t-80303)",
    pickedWords.test(pickedRow.room.active) && /한도|limit/i.test(pickedRow.room.active) &&
      !pickedWords.test(pickedRow.room.other) && !pickedWords.test(pickedRow.off.active) &&
      !pickedWords.test(pickedRow.none.active),
    JSON.stringify(pickedRow),
  );

  // A refused apply (the situation changed) surfaces as an error and the
  // window re-reads the accounts rather than pretending.
  const refused = await page.evaluate(async ({ report }) => {
    window.__ACCOUNT_USAGE__ = report;
    window.__SWITCH_APPLIES__ = [];
    window.__SWITCH_REFUSES__ = "상황이 바뀌어 전환하지 않았습니다 — 다시 확인하세요";
    await readClaudePlan();
    document.getElementById("account-switch-now").click();
    await new Promise((done) => setTimeout(done, 80));
    delete window.__SWITCH_REFUSES__;
    return { applies: window.__SWITCH_APPLIES__.length, active: accountProvider("claude").state.report.active };
  }, { report: plan("ask", switching, "tok-ask-2") });
  ok(
    "a refused apply is one refused call, and the window's account stays what the backend says",
    refused.applies === 1 && refused.active === "a-fixture",
    JSON.stringify(refused),
  );

  // ---- 4. a proposal's button applies that proposal and no other (astra R1) ----
  // The notice for proposal B is still on screen when the next beat brings
  // proposal C. B's button must not apply C: it carries B's token, and the
  // window — which already holds C — sends nothing for it. B's notice is
  // withdrawn when C arrives; C's own button applies C, once. A mode change
  // retires C's button the same way.
  const bound = await page.evaluate(async ({ b, c, off }) => {
    // A proposal's notice — not a switch's receipt, whose one button opens the
    // accounts and applies nothing (t-46106).
    const noticeOf = (who) => [...document.querySelectorAll(".toast")]
      .find((one) => one.querySelector(".toast-action") && !one.dataset.switchReceipt &&
        one.textContent.includes(who)) ?? null;
    window.__SWITCH_APPLIES__ = [];
    const errors = [];
    const showing = window.showError;
    window.showError = (error) => errors.push(String(error));
    const held = window.__ACCOUNTS__;
    window.__ACCOUNTS__ = { ...held, accounts: [...held.accounts, { ...held.accounts[1], id: "c-fixture" }] };
    accountProvider("claude").state.report = window.__ACCOUNTS__;
    try {
      window.__ACCOUNT_USAGE__ = b;
      await readClaudePlan();
      const noticeB = noticeOf("b…ture");
      const buttonB = noticeB?.querySelector(".toast-action") ?? null;
      window.__ACCOUNT_USAGE__ = c;
      await readClaudePlan();
      const noticeC = noticeOf("c…ture");
      const buttonC = noticeC?.querySelector(".toast-action") ?? null;
      const withdrawn = Boolean(noticeB) && !noticeB.isConnected;
      buttonB?.click();
      await new Promise((done) => setTimeout(done, 60));
      const afterB = window.__SWITCH_APPLIES__.map((one) => one.token);
      const refusedSaid = errors.length;
      buttonC?.click();
      await new Promise((done) => setTimeout(done, 60));
      const afterC = window.__SWITCH_APPLIES__.map((one) => one.token);
      // The mode moves to `off`: C's notice goes, and its button retires too.
      window.__ACCOUNT_USAGE__ = off;
      window.__SWITCH_APPLIES__ = [];
      await readClaudePlan();
      buttonC?.click();
      await new Promise((done) => setTimeout(done, 60));
      return {
        hadB: Boolean(buttonB), hadC: Boolean(buttonC), withdrawn,
        afterB, refusedSaid, afterC,
        cWithdrawn: Boolean(noticeC) && !noticeC.isConnected,
        afterOff: window.__SWITCH_APPLIES__.map((one) => one.token),
      };
    } finally {
      window.showError = showing;
      window.__ACCOUNTS__ = held;
      accountProvider("claude").state.report = held;
    }
  }, {
    b: plan("ask", { kind: "switch", from: "a-fixture", to: "b-fixture", reason: "walled" }, "tok-proposal-b"),
    c: plan("ask", { kind: "switch", from: "a-fixture", to: "c-fixture", reason: "walled" }, "tok-proposal-c"),
    off: plan("off", { kind: "stay", why: "off" }, "tok-proposal-off"),
  });
  ok(
    "a proposal's button applies that proposal and no other: B's button pressed after C arrived applies nothing and says the proposal changed, B's notice is withdrawn, C's button applies C once, and a mode change retires C's button too",
    bound.hadB && bound.hadC && bound.withdrawn &&
      bound.afterB.length === 0 && bound.refusedSaid === 1 &&
      bound.afterC.length === 1 && bound.afterC[0] === "tok-proposal-c" &&
      bound.cWithdrawn && bound.afterOff.length === 0,
    JSON.stringify(bound),
  );

  // ---- 5. a quiet poll is quiet on screen too (astra E1) ----------------
  // The backend's quiet poll writes nothing; the window's answer to the
  // same report must change nothing on screen either. The same meaning read
  // again: zero DOM mutations in the accounts list, its count and note, the
  // proposal line and the bar's "next". A figure that moved rewrites its
  // gauge line; a countdown that crossed a minute rewrites its gauge line;
  // neither throws a row away.
  const quiet = await page.evaluate(async ({ report, moved, sooner }) => {
    showSettingsPane("provider-accounts");
    window.__ACCOUNT_USAGE__ = report;
    // Whatever the earlier sections set moving lands first.
    await new Promise((done) => setTimeout(done, 250));
    await readClaudePlan();
    await new Promise((done) => setTimeout(done, 250));
    const watched = ["account-list", "account-count", "account-note", "account-switch-note", "sb-claude-next", "account-add"]
      .map((id) => document.getElementById(id))
      .filter(Boolean);
    const seen = [];
    const watcher = new MutationObserver((records) => seen.push(...records));
    for (const node of watched) {
      watcher.observe(node, { subtree: true, childList: true, attributes: true, characterData: true });
    }
    const flush = async () => {
      await new Promise((done) => setTimeout(done, 30));
      const taken = seen.length + watcher.takeRecords().length;
      seen.length = 0;
      return taken;
    };
    const rowOf = (id) => document.querySelector(`#account-list [data-account-row="${id}"]`);
    const gaugeOf = (id) => document.querySelector(`#account-list .account-gauge[data-account="${id}"]`)?.textContent ?? "";
    const rowsBefore = [rowOf("a-fixture"), rowOf("b-fixture")];
    await readClaudePlan();
    await readClaudePlan();
    const same = await flush();
    window.__ACCOUNT_USAGE__ = moved;
    await readClaudePlan();
    const figure = await flush();
    const figureSaid = gaugeOf("b-fixture");
    window.__ACCOUNT_USAGE__ = sooner;
    await readClaudePlan();
    const countdown = await flush();
    const countdownSaid = gaugeOf("a-fixture");
    watcher.disconnect();
    const rowsAfter = [rowOf("a-fixture"), rowOf("b-fixture")];
    return {
      same, figure, figureSaid, countdown, countdownSaid,
      rowsKept: rowsBefore.every(Boolean) && rowsBefore.every((row, at) => row === rowsAfter[at]),
    };
  }, (() => {
    // Half a minute into each countdown's minute, so the test itself never
    // crosses one.
    const at = Date.now() + 30_000;
    const report = plan("ask", { kind: "stay", why: "room" }, "tok-quiet");
    for (const row of report.accounts) {
      row.usage.session.resets_at = at + 3 * 3_600_000;
      row.usage.weekly.resets_at = at + 6 * 86_400_000;
    }
    const moved = structuredClone(report);
    moved.accounts[1].usage.session.used_percent = 11;
    const sooner = structuredClone(moved);
    sooner.accounts[0].usage.session.resets_at -= 60_000;
    return { report, moved, sooner };
  })());
  ok(
    "the same report read again changes nothing on screen — zero mutations in the accounts list, its count and note, the proposal line and the bar — while a figure or a countdown that moved rewrites its own gauge line and keeps every row",
    quiet.same === 0 && quiet.figure > 0 && quiet.figureSaid.includes("11%") &&
      quiet.countdown > 0 && quiet.countdownSaid.includes("2h 59m") && quiet.rowsKept,
    JSON.stringify(quiet),
  );

  // ---- 6. a person's pick the ledger did not record is said (astra R4) ----
  const unrecorded = await page.evaluate(async (accounts) => {
    const errors = [];
    const showing = window.showError;
    window.showError = (error) => errors.push(String(error));
    try {
      window.__ACCOUNTS__ = { ...accounts, active: "a-fixture", switch_unrecorded: "원장이 전환 영수증을 거절했습니다: NotDurable" };
      accountProvider("claude").state.report = window.__ACCOUNTS__;
      await pickAccount(accountProvider("claude"), "b-fixture");
      await pickAccount(accountProvider("claude"), "");
      window.__ACCOUNTS__ = { ...accounts, active: "a-fixture" };
      accountProvider("claude").state.report = window.__ACCOUNTS__;
      await pickAccount(accountProvider("claude"), "b-fixture");
      return { errors };
    } finally {
      window.showError = showing;
    }
  }, accounts);
  ok(
    "a person's pick the ledger refused to record is said as such — for a managed account and for the machine's own login — and a recorded pick says nothing",
    unrecorded.errors.length === 2 &&
      unrecorded.errors.every((said) => said.includes("NotDurable")),
    JSON.stringify(unrecorded),
  );

  // ---- 7. every pane says its account and share (t-46106) ----------------
  // The bar names the default by its short id; each Claude pane's row names
  // its own login's account and share; a pane left on the old account says
  // where it stands — the person's pane in a person's hands, a working one
  // moving at its turn's end. A pane the plan does not count (not Claude's)
  // wears nothing.
  const NEW = "acct-fixture-0554";
  const OLD = "acct-fixture-6252";
  const census = (panes, active = NEW) => ({
    accounts: [
      { id: NEW, organization_type: "claude_team", active: active === NEW,
        usage: { provider: "claude", session: { used_percent: 12, window_minutes: 300, resets_at: Date.now() + 3_600_000 }, weekly: { used_percent: 25, window_minutes: 10080, resets_at: Date.now() + 6 * 86_400_000 }, fable_weekly: null, updated_at: Date.now(), error: null, status: "ok", account: NEW },
        fetching: false },
      { id: OLD, organization_type: "claude_max", active: active === OLD,
        usage: { provider: "claude", session: { used_percent: 98, window_minutes: 300, resets_at: Date.now() + 3_600_000 }, weekly: { used_percent: 60, window_minutes: 10080, resets_at: Date.now() + 6 * 86_400_000 }, fable_weekly: null, updated_at: Date.now(), error: null, status: "ok", account: OLD },
        fetching: false },
    ],
    plan: {
      mode: "auto", active, decision: { kind: "stay", why: "cooldown" }, landing: active,
      fitness: [
        { id: NEW, room_percent: 75, unfit: null, next_reset_ms: null },
        { id: OLD, room_percent: 0, unfit: "blocked", next_reset_ms: Date.now() + 3_600_000 },
      ],
      next: null, walled: [], panes, last_switch_ms: Date.now() - 60_000,
      cooldown_until_ms: Date.now() + 4 * 60_000, failed_recently: [], token: `tok-census-${panes.length}`,
      now_ms: Date.now(),
    },
    sent: 0, fetching: false,
  });
  const shown = await page.evaluate(async ({ report, NEW }) => {
    window.__ACCOUNTS__ = { ...window.__ACCOUNTS__, active: NEW };
    accountProvider("claude").state.report = window.__ACCOUNTS__;
    window.__ACCOUNT_USAGE__ = report;
    window.__SWITCH_APPLIES__ = [];
    await readClaudePlan();
    claudeUsage = { ...report.accounts[0].usage };
    paintUsageSegments();
    const bar = document.getElementById("sb-claude-account");
    const chipOf = (term, agent = "claude") => makeAgentRow({
      term, state: "done", agent, depth: 0, tab: { worktree: null, id: `t-${term}` },
    }).querySelector(".wt-agent-account");
    const said = (term, agent) => {
      const chip = chipOf(term, agent);
      return chip ? { words: chip.textContent, tip: chip.dataset.tip ?? "" } : null;
    };
    const live = makeAgentRow({
      term: 4602, state: "working", agent: "claude", depth: 0, tab: { worktree: null, id: "t-4602" },
    }).querySelector(".wt-agent-meta .wt-agent-account");
    // The default account at its share is the ordinary case the row no longer shows (2026-11-05): its words ride
    // in the row's tooltip, and only an account off the ordinary keeps a chip.
    const currentTip = makeAgentRow({
      term: 4601, state: "done", agent: "claude", depth: 0, tab: { worktree: null, id: "t-4601" },
    }).dataset.tip ?? "";
    return {
      bar: bar.textContent, barShown: !bar.hidden, barTip: bar.dataset.tip ?? "",
      current: said(4601), currentTip, turnEnd: said(4602), person: said(4603), left: said(4604),
      notCounted: said(4609, "codex"), liveInMeta: Boolean(live),
      next: document.getElementById("sb-claude-next").textContent,
      applies: window.__SWITCH_APPLIES__.length,
    };
  }, {
    report: census([
      { term: 4601, worker: "w-1", account: NEW, stance: "current" },
      { term: 4602, worker: "w-2", account: OLD, stance: "turn_end" },
      { term: 4603, worker: "w-3", account: OLD, stance: "person" },
      { term: 4604, worker: null, account: null, stance: "left" },
    ]),
    NEW,
  });
  ok(
    "the bar names the default account by its short id, a Claude pane on the default account says its account and share in its row's tooltip, a pane on the old account says where it stands on the row — the person's in a person's hands, a working one at its turn's end — and every chip explains itself on hover",
    shown.barShown && shown.bar === "a…0554" && shown.barTip.includes(NEW) &&
      // The fullest window is the share a pane is held to — the week's 25%,
      // over the session's 12%, as the bar's own figure picks.
      shown.current === null && shown.currentTip.includes("a…0554 25%") &&
      shown.turnEnd?.words === "옛 계정 a…6252 98% — 턴 끝에 옮김" && shown.turnEnd.tip.includes(OLD) &&
      shown.person?.words === "옛 계정 a…6252 98% — 사람이 쓰는 중" && shown.person.tip.length > 0 &&
      shown.left?.words === "계정 모름" && shown.left.tip.length > 0 &&
      shown.notCounted === null && shown.liveInMeta &&
      /옛 계정 판 2|old accounts 2/.test(shown.next) && shown.applies === 0,
    JSON.stringify(shown),
  );

  // A press on the bar says of each pane still on the old account why it is there, and a press on one goes to it: to
  // that pane of a split tab, and off a page that covers the stage.
  const old = await page.evaluate(async ({ report }) => {
    const term = await openTermTab({ placement: "tab" });
    paneAgents.set(term, "claude");
    panePrompts.set(term, "결제 화면 고치기");
    await splitActivePane("vertical");
    await openTermTab({ placement: "tab" });
    report.plan.panes.push({ term, worker: null, account: report.plan.panes[1].account, stance: "unread" });
    window.__ACCOUNT_USAGE__ = report;
    await readClaudePlan();
    const bar = document.getElementById("sb-claude-next").textContent;
    setSettingsOpen(true);
    document.getElementById("sb-usage-roster").click();
    await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
    const rows = [...document.querySelectorAll('#usage-body .usage-roster-row[data-provider="claude"] .usage-old-pane')];
    const said = rows.map((row) => [...row.children].map((one) => one.textContent));
    rows.at(-1).click();
    await new Promise((done) => setTimeout(done, 80));
    return { bar, said, front: activePaneOf(currentTab()) === term, shut: !usagePanelOpen, bare: settingsView.hidden };
  }, {
    report: census([
      { term: 4601, worker: "w-1", account: NEW, stance: "current" },
      { term: 4602, worker: "w-2", account: OLD, stance: "turn_end" },
      { term: 4605, worker: null, account: OLD, stance: "permission" },
      { term: 4604, worker: null, account: null, stance: "left" },
    ]),
  });
  ok(
    "a press on the bar's count says of each pane on the old account why it stays there, and a press on one brings it to the front",
    /옛 계정 판 3/.test(old.bar) && old.said.length === 3 && old.said[0][1].startsWith("턴이 끝나면") &&
      old.said[1][1].includes("권한 모드") && old.said[2][0] === "결제 화면 고치기" && old.said[2][1].includes("확인하지 못해") &&
      old.front && old.shut && old.bare,
    JSON.stringify(old),
  );

  // Two accounts whose ids end alike are told apart: the short name grows
  // until it is one account's alone.
  const alike = await page.evaluate(() => {
    window.__ACCOUNTS__ = {
      ...window.__ACCOUNTS__,
      accounts: [{ id: "acct-one-0554" }, { id: "acct-two-0554" }],
    };
    accountProvider("claude").state.report = window.__ACCOUNTS__;
    accountProvider("claude").state.usage = {};
    return ["acct-one-0554", "acct-two-0554", "a-1"].map((id) => accountShortId(accountProvider("claude"), id));
  });
  ok(
    "two account ids that end alike get short names that still tell them apart, and a short id is shown whole",
    alike[0] !== alike[1] && alike[0].startsWith("a…") && alike[0].endsWith("0554") && alike[2] === "a-1",
    JSON.stringify(alike),
  );

  // ---- 8. a switch's receipt says its four counts (t-46106) ---------------
  // The beat's switch and the person's pick say the same thing: what moved,
  // what moves at its turn's end, what is the person's, what is left — the
  // meaning on hover, and one real button that opens the accounts.
  const receipt = await page.evaluate(async ({ report, accounts, NEW, OLD }) => {
    const receipts = () => [...document.querySelectorAll(".toast[data-switch-receipt]")];
    for (const one of receipts()) one.remove();
    window.__ACCOUNTS__ = { ...accounts, accounts: [...accounts.accounts, { id: NEW }, { id: OLD }], active: OLD };
    accountProvider("claude").state.report = window.__ACCOUNTS__;
    window.__ACCOUNT_USAGE__ = report;
    window.__SWITCH_APPLIES__ = [];
    window.__SWITCH_APPLIED__ = {
      key: "switch-1", from: OLD, to: NEW, switched_default: true, default_ms: 3,
      panes: [], census: { moved: 5, at_turn_end: 2, person: 1, left: 0 }, receipts: 6, total_ms: 40,
    };
    await readClaudePlan();
    await new Promise((done) => setTimeout(done, 80));
    const beat = receipts().at(-1) ?? null;
    const button = beat?.querySelector(".toast-action") ?? null;
    const said = {
      words: beat?.querySelector(".toast-text")?.textContent ?? "",
      tip: beat?.dataset.tip ?? "",
      button: button?.tagName ?? null,
      buttonType: button?.getAttribute("type") ?? null,
      buttonTip: button?.dataset.tip ?? "",
    };
    button?.click();
    await new Promise((done) => setTimeout(done, 80));
    said.opened = !document.getElementById("settings-view")?.hidden && settingsPane === "provider-accounts";
    // The person's pick says the same four counts, out of the pick's answer.
    for (const one of receipts()) one.remove();
    window.__ACCOUNTS__ = { ...window.__ACCOUNTS__, active: OLD };
    accountProvider("claude").state.report = window.__ACCOUNTS__;
    const picked = window.__ACCOUNTS__;
    window.__ACCOUNTS__ = { ...picked, switched: { moved: 2, at_turn_end: 1, person: 0, left: 1 } };
    accountProvider("claude").state.report = { ...picked };
    await pickAccount(accountProvider("claude"), NEW);
    const pick = receipts().at(-1) ?? null;
    said.pick = pick?.querySelector(".toast-text")?.textContent ?? "";
    // A pick whose account has no room for some panes says them as a fifth
    // count, out of the same answer (t-124254).
    for (const one of receipts()) one.remove();
    window.__ACCOUNTS__ = { ...picked, switched: { moved: 0, at_turn_end: 1, person: 0, left: 0, when_free: 2 } };
    accountProvider("claude").state.report = { ...picked };
    await pickAccount(accountProvider("claude"), NEW);
    const waiting = receipts().at(-1) ?? null;
    said.whenFree = waiting?.querySelector(".toast-text")?.textContent ?? "";
    said.whenFreeTip = waiting?.dataset.tip ?? "";
    delete window.__SWITCH_APPLIED__;
    return said;
  }, {
    report: (() => {
      const switching = census([], OLD);
      switching.plan.decision = { kind: "switch", from: OLD, to: NEW, reason: { near_limit: { window: "session", used_percent: 92 } } };
      switching.plan.landing = NEW;
      switching.plan.token = "tok-census-switch";
      return switching;
    })(),
    accounts,
    NEW,
    OLD,
  });
  ok(
    "a switch's receipt says what became of the panes in four counts — moved, at their turn's end, the person's, left — with what each means on hover and a real button that opens the accounts; the person's pick says the same",
    /옮긴 판 5 · 턴 끝에 옮길 판 2 · 사람 판 1 · 남은 판 0/.test(receipt.words) &&
      receipt.tip.includes("턴 끝에 옮길 판") && receipt.button === "BUTTON" && receipt.buttonType === "button" &&
      receipt.buttonTip.length > 0 && receipt.opened &&
      /옮긴 판 2 · 턴 끝에 옮길 판 1 · 사람 판 0 · 남은 판 1/.test(receipt.pick),
    JSON.stringify(receipt),
  );
  ok(
    "a pick whose account has no room for some panes says them as a fifth count — they move once the account frees — with what it means on hover, and a receipt with no such pane says no fifth count (t-124254)",
    /옮긴 판 0 · 턴 끝에 옮길 판 1 · 사람 판 0 · 남은 판 0 · 계정이 풀리면 옮길 판 2/.test(receipt.whenFree) &&
      receipt.whenFreeTip.includes("계정이 풀리면 옮길 판:") &&
      !receipt.words.includes("계정이 풀리면") && !receipt.pick.includes("계정이 풀리면") &&
      !receipt.tip.includes("계정이 풀리면"),
    JSON.stringify(receipt),
  );

  // ---- 9. 한도에 닿은 판은 쉬운 말로, 다섯 언어 모두 (t-81155) ------------
  // 「벽에 선 판」·「walled panes」·「上限の壁」·「墙前窗格」·「en el muro」는
  // 코드베이스 말이다. 계정 안내 두 줄, 제안, 상태 막대, 판의 계정 조각과 그 호버,
  // 판만 옮긴 영수증을 다섯 언어로 읽고, 창의 사전 전체에서도 같은 말을 찾는다.
  const plain = await page.evaluate(async ({ report }) => {
    const WALL = /(?<!완)벽|\b(?:wall|walls|walled|muro|muros|pared|paredes)\b|[壁墙牆]/i;
    const walled = (text) => WALL.test(String(text).replace(/\{\{\w+\}\}/g, ""));
    const receipts = () => [...document.querySelectorAll(".toast[data-switch-receipt]")];
    const saved = locale;
    const seen = {};
    for (const code of ["ko", "en", "ja", "zh", "es"]) {
      setLocale(code, { refresh: false, persist: false });
      window.__ACCOUNTS__ = { ...window.__ACCOUNTS__, active: "a-fixture" };
      accountProvider("claude").state.report = window.__ACCOUNTS__;
      window.__ACCOUNT_USAGE__ = { ...report, plan: { ...report.plan, token: `tok-plain-${code}` } };
      showSettingsPane("provider-accounts");
      await readClaudePlan();
      const plan = accountProvider("claude").state.usage.plan;
      const chip = paneAccountWords(4701);
      for (const one of receipts()) one.remove();
      window.__SWITCH_APPLIED__ = {
        key: `switch-plain-${code}`, from: "a-fixture", to: "b-fixture", switched_default: false, default_ms: 0,
        panes: [], census: { moved: 1, at_turn_end: 0, person: 0, left: 0 }, receipts: 1, total_ms: 10,
      };
      await applyAccountSwitch(accountProvider("claude"), plan.token);
      seen[code] = {
        hint: document.getElementById("account-note").textContent,
        autoHint: document.querySelector('[data-i18n="settings.accounts.autoSwitchHint"]')?.textContent ?? "",
        proposal: document.getElementById("account-switch-said").textContent,
        panesOnly: accountSwitchProposal(accountProvider("claude"), { ...plan, decision: { kind: "stay", why: "off" } }),
        next: document.getElementById("sb-claude-next").textContent,
        chip: chip?.words ?? "",
        chipTip: chip?.tip ?? "",
        moved: receipts().at(-1)?.querySelector(".toast-text")?.textContent ?? "",
      };
    }
    delete window.__SWITCH_APPLIED__;
    setLocale(saved, { refresh: false, persist: false });
    const catalog = [];
    for (const [code, words] of Object.entries(CATALOG)) {
      for (const [key, value] of Object.entries(words)) {
        if (walled(value)) catalog.push(`${code}:${key}: ${value}`);
      }
    }
    const screen = Object.entries(seen).flatMap(([code, words]) =>
      Object.entries(words).filter(([, said]) => walled(said)).map(([where, said]) => `${code}.${where}: ${said}`));
    return { seen, screen, catalog };
  }, {
    report: (() => {
      const walledPanes = plan("ask", switching, "tok-plain");
      walledPanes.plan.panes = [{ term: 4701, worker: "w-1", account: "a-fixture", stance: "walled" }];
      return walledPanes;
    })(),
  });
  const limitWord = { ko: /한도/, en: /limit/i, ja: /上限/, zh: /上限/, es: /límite/i };
  const said = (where) => Object.fromEntries(Object.entries(plain.seen).map(([code, words]) => [code, words[where]]));
  ok(
    "a pane at its limit is said in plain words in all five languages — the account hints, the proposal, the bar, the pane's chip and its hover, and the receipt that moved only panes say 한도/limit/上限/límite and never 벽/wall/壁/墙/muro (t-81155)",
    plain.screen.length === 0 &&
      Object.entries(limitWord).every(([code, word]) =>
        ["hint", "autoHint", "proposal", "panesOnly", "next", "chip", "chipTip", "moved"]
          .every((where) => plain.seen[code]?.[where]?.length > 0) &&
        word.test(plain.seen[code].panesOnly) && word.test(plain.seen[code].chip) &&
        word.test(plain.seen[code].moved) && word.test(plain.seen[code].next)) &&
      // Each language is read in its own words, not the Korean source five times.
      new Set(Object.values(said("panesOnly"))).size === 5 && new Set(Object.values(said("moved"))).size === 5,
    JSON.stringify({ screen: plain.screen, seen: plain.seen }),
  );
  ok(
    "no word in the window's five catalogs says 벽/wall/壁/墙/muro — key names and {{placeholders}} are not read (t-81155)",
    plain.catalog.length === 0,
    JSON.stringify(plain.catalog),
  );

  // ---- 5. a login's last days are said on its row ---------------------
  // Claude Code names the day a stored sign-in ends (`loginExpiresAt`,
  // 2.1.318); the backend answers the days left as a verdict's third word
  // when that day is within its ten-day window.
  const ending = await page.evaluate(async () => {
    const row = (id, extra = {}) => ({
      id, email: `${id}@example.test`, label: `${id}@example.test`, organization_name: "Acme",
      organization_type: "claude_max", signed_in: true, login_expired: false, added_at: 1, ...extra,
    });
    window.__ACCOUNTS__ = {
      accounts: [row("in-three"), row("tomorrow"), row("today"), row("far"), row("older-cli"), row("dead"), row("no-credentials", { signed_in: false })],
      active: "far",
      can_add: true,
    };
    window.__ANSWER__.verify_claude_accounts = () => [
      ["in-three", true, 3], ["tomorrow", true, 1], ["today", true, 0], ["far", true, null],
      // An older CLI answers two words; a dead login's days are not said.
      ["older-cli", true], ["dead", false, 2], ["no-credentials", null, 4],
    ];
    setSettingsOpen(true);
    showSettingsPane("agents");
    await refreshAccounts(accountProvider("claude"));
    await new Promise((done) => setTimeout(done, 60));
    const read = () => Object.fromEntries([...document.querySelectorAll("#account-list .account-row")].map((one) => [
      one.querySelector(".agent-row-name").textContent.split("@")[0],
      {
        under: one.querySelector(".agent-row-cmd").textContent,
        alarmed: one.classList.contains("is-alarmed"),
        canRelogin: Boolean(one.querySelector(".account-relogin")),
      },
    ]));
    const ko = read();
    const expect = {
      inThree: t("settings.accounts.endsIn", "로그인이 {{n}}일 뒤 만료됩니다 — 다시 로그인하면 연장됩니다", { n: 3 }),
      tomorrow: t("settings.accounts.endsInADay", "로그인이 하루 뒤 만료됩니다 — 다시 로그인하면 연장됩니다"),
      today: t("settings.accounts.endsWithinADay", "로그인이 하루 안에 만료됩니다 — 다시 로그인하세요"),
      expired: t("settings.accounts.expired", "로그인이 만료되었습니다 — 다시 로그인하세요"),
      signedOut: t("settings.accounts.signedOut", "로그인이 없습니다 — 다시 로그인하세요"),
    };
    const saved = locale;
    setLocale("en", { refresh: false, persist: false });
    paintAccounts(accountProvider("claude"));
    const en = read();
    setLocale(saved, { refresh: false, persist: false });
    delete window.__ANSWER__.verify_claude_accounts;
    setSettingsOpen(false);
    return { ko, en, expect };
  });
  ok(
    "an account whose login ends within ten days says the days left on its row — three sentences, the row calm and its 「다시 로그인」 there — and a login further out, an older CLI's two-word verdict, a dead login and a row with no credentials say what they said before",
    ending.ko["in-three"]?.under === `Acme · 맥스 · ${ending.expect.inThree}` && ending.expect.inThree.includes("3일") &&
      ending.ko.tomorrow?.under === `Acme · 맥스 · ${ending.expect.tomorrow}` &&
      ending.ko.today?.under === `Acme · 맥스 · ${ending.expect.today}` &&
      ["in-three", "tomorrow", "today"].every((id) => !ending.ko[id].alarmed && ending.ko[id].canRelogin) &&
      ending.ko.far?.under === "Acme · 맥스" && ending.ko["older-cli"]?.under === "Acme · 맥스" &&
      ending.ko.dead?.under === ending.expect.expired && ending.ko.dead.alarmed &&
      ending.ko["no-credentials"]?.under === ending.expect.signedOut &&
      ending.en["in-three"]?.under === "Acme · Max · the login ends in 3 days — sign in again to renew it" &&
      // Lengths of time, never calendar days: a whole day left may still end tomorrow morning.
      ending.expect.tomorrow.includes("하루 뒤") && ending.expect.today.includes("하루 안에") &&
      ending.en.tomorrow?.under.endsWith("the login ends in a day — sign in again to renew it") &&
      ending.en.today?.under.endsWith("the login ends within a day — sign in again"),
    JSON.stringify(ending),
  );

  // ---- 6. Codex auto-switch setting + proposal banner --------------------
  const codexAccounts = {
    can_add: true,
    active: "codex-alpha-1111",
    system_label: "system@example.com",
    system_kind: "oauth",
    system_home: "~/.codex",
    accounts: [
      {
        id: "codex-alpha-1111",
        label: "alpha@example.com · Work",
        email: "alpha@example.com",
        workspace_label: "Work",
        added_at: 1,
        signed_in: true,
      },
      {
        id: "codex-beta-2222",
        label: "beta@example.com · Personal",
        email: "beta@example.com",
        workspace_label: "Personal",
        added_at: 2,
        signed_in: true,
      },
    ],
  };
  const codexPlan = (mode, decision, token, extra = {}) => ({
    mode,
    active: extra.active ?? "codex-alpha-1111",
    decision,
    fitness: extra.fitness ?? [
      { id: "codex-alpha-1111", room_percent: 7, unfit: null, next_reset_ms: Date.now() + 3_600_000 },
      { id: "codex-beta-2222", room_percent: 90, unfit: null, next_reset_ms: null },
    ],
    next: extra.next ?? { id: "codex-beta-2222", room_percent: 90, unfit: null, next_reset_ms: null },
    last_switch_ms: extra.lastSwitchMs ?? null,
    cooldown_until_ms: extra.cooldownUntilMs ?? null,
    picked_at_ms: extra.pickedAtMs ?? null,
    token,
    now_ms: Date.now(),
  });
  const codexSwitchDecision = {
    kind: "switch",
    from: "codex-alpha-1111",
    to: "codex-beta-2222",
    reason: { near_limit: { window: "session", used_percent: 93 } },
  };

  await page.evaluate(({ accounts, plan }) => {
    window.__CODEX_ACCOUNTS__ = JSON.parse(JSON.stringify(accounts));
    window.__CODEX_SWITCH_PLAN__ = plan;
    window.__CODEX_AUTOSWITCH_MODE__ = "ask";
    window.__CODEX_USAGE__ = {
      provider: "codex",
      session: { used_percent: 93, window_minutes: 300, resets_at: Date.now() + 3_600_000 },
      weekly: { used_percent: 40, window_minutes: 10080, resets_at: Date.now() + 5 * 86_400_000 },
      fable_weekly: null,
      updated_at: Date.now(),
      error: null,
      status: "ok",
      account: "codex-alpha-1111",
    };
    window.__CODEX_HAND_LOG__ = [];
    window.__ANSWER__.settings_snapshot = () => ({
      revision: 1,
      codex_autoswitch_mode: window.__CODEX_AUTOSWITCH_MODE__ ?? "ask",
    });
    window.__ANSWER__.set_codex_autoswitch_mode = (args, options) => {
      const hand = options?.headers?.["zerocode-hand"] ?? null;
      window.__CODEX_HAND_LOG__.push(["set_codex_autoswitch_mode", args?.mode, hand]);
      if (hand !== "person") throw new Error("person-only: set_codex_autoswitch_mode");
      window.__CODEX_AUTOSWITCH_MODE__ = args.mode;
      return { revision: 1, codex_autoswitch_mode: args.mode };
    };
    window.__ANSWER__.apply_codex_account_switch = (args, options) => {
      const hand = options?.headers?.["zerocode-hand"] ?? null;
      window.__CODEX_HAND_LOG__.push(["apply_codex_account_switch", args?.token, hand]);
      if (hand !== "person" && hand !== "program") throw new Error("person-only: apply_codex_account_switch");
      window.__CODEX_SWITCH_APPLIES__ = [...(window.__CODEX_SWITCH_APPLIES__ ?? []), args];
      if (window.__CODEX_PLAN_AFTER_REFUSAL__) {
        window.__CODEX_SWITCH_PLAN__ = window.__CODEX_PLAN_AFTER_REFUSAL__;
        throw new Error("전환 제안이 이미 변경되었습니다. 최신 사용량을 확인해 주세요.");
      }
      window.__CODEX_ACCOUNTS__ = { ...window.__CODEX_ACCOUNTS__, active: "codex-beta-2222" };
      const applied = window.__CODEX_SWITCH_APPLIED_PLAN__ ?? {
        mode: window.__CODEX_AUTOSWITCH_MODE__ ?? "ask",
        active: "codex-beta-2222",
        decision: { kind: "stay", why: "cooldown" },
        fitness: [],
        next: null,
        last_switch_ms: Date.now(),
        cooldown_until_ms: Date.now() + 300_000,
        picked_at_ms: null,
        token: "codex-applied-token",
        now_ms: Date.now(),
      };
      window.__CODEX_SWITCH_PLAN__ = applied;
      return applied;
    };
    setSettingsOpen(true);
    showSettingsPane("provider-accounts");
  }, {
    accounts: codexAccounts,
    plan: codexPlan("ask", codexSwitchDecision, "tok-codex-secret-1"),
  });

  await page.waitForFunction(
    () => Boolean(document.getElementById("codex-autoswitch")) &&
      Boolean(document.getElementById("codex-switch-note")) &&
      !document.getElementById("codex-switch-note").hidden,
    undefined,
    { timeout: 5000 },
  );

  const codexInitial = await page.evaluate(() => {
    const select = document.getElementById("codex-autoswitch");
    const note = document.getElementById("codex-switch-note");
    const said = document.getElementById("codex-switch-said");
    const nowBtn = document.getElementById("codex-switch-now");
    const dismissBtn = document.getElementById("codex-switch-dismiss");
    return {
      value: select?.value ?? null,
      options: [...(select?.options ?? [])].map((o) => o.value),
      noteShown: note ? !note.hidden : false,
      nowShown: nowBtn ? !nowBtn.hidden : false,
      dismissShown: dismissBtn ? !dismissBtn.hidden : false,
      said: said?.textContent ?? "",
      domHtml: note?.outerHTML ?? "",
      applies: (window.__CODEX_SWITCH_APPLIES__ ?? []).length,
    };
  });
  ok(
    "Codex autoswitch defaults to ask, shows compact localized proposal from codex_account_usage, and discloses no email, full id, or backend token",
    codexInitial.value === "ask" &&
      JSON.stringify(codexInitial.options) === JSON.stringify(["off", "ask", "auto"]) &&
      codexInitial.noteShown && codexInitial.nowShown && codexInitial.dismissShown &&
      codexInitial.said.length > 0 &&
      !codexInitial.said.includes("@") &&
      !codexInitial.said.includes("codex-beta-2222") &&
      !codexInitial.said.includes("codex-alpha-1111") &&
      !codexInitial.domHtml.includes("tok-codex-secret-1") &&
      codexInitial.applies === 0,
    JSON.stringify(codexInitial),
  );

  // A usage read returns fresh objects without the CLI's verdicts, even if
  // the same accounts now appear in a different order.
  const readCodexUsage = async (token) => {
    await page.evaluate((token) => {
      window.__CODEX_SWITCH_PLAN__ = { ...window.__CODEX_SWITCH_PLAN__, token };
      return refreshCodexUsage(false);
    }, token);
    await page.waitForFunction((token) => accountProvider("codex").state.usage.plan?.token === token, token);
  };
  const expiration = (id = "codex-beta-2222") => page.evaluate((id) => {
    const row = document.querySelector(`#codex-account-list [data-account-row="${id}"]`);
    return {
      alarm: row.classList.contains("is-alarmed") && Boolean(row.querySelector(".account-alarm")),
      expired: row.querySelector(".agent-row-cmd").textContent === t("settings.accounts.expired", "로그인이 만료되었습니다 — 다시 로그인하세요"),
      hidden: document.getElementById("codex-switch-note").hidden,
    };
  }, id);
  await page.evaluate(() => {
    window.__ANSWER__.codex_account_list = () => structuredClone(window.__CODEX_ACCOUNTS__);
    window.__ANSWER__.verify_codex_accounts = () => new Promise((resolve) => {
      window.__FINISH_CODEX_VERIFY__ = resolve;
    });
    window.__PENDING_CODEX_VERIFY__ = verifyAccounts(accountProvider("codex"));
  });
  await readCodexUsage("usage-during-verification");
  await page.evaluate(async () => {
    window.__FINISH_CODEX_VERIFY__([["codex-alpha-1111", true], ["codex-beta-2222", false]]);
    await window.__PENDING_CODEX_VERIFY__;
    delete window.__ANSWER__.verify_codex_accounts;
    delete window.__FINISH_CODEX_VERIFY__;
    delete window.__PENDING_CODEX_VERIFY__;
  });
  const pending = await expiration();
  ok(
    "a Codex verification in flight survives a usage refresh and rules out an expired target",
    pending.alarm && pending.expired && pending.hidden,
    JSON.stringify(pending),
  );

  // Establish an expired login independently, even if the pending result was lost.
  await page.evaluate(async () => {
    window.__CODEX_VERDICTS__ = [["codex-alpha-1111", true], ["codex-beta-2222", false]];
    await verifyAccounts(accountProvider("codex"));
    window.__CODEX_ACCOUNTS__.accounts.reverse();
    window.__CODEX_VERDICTS__ = [];
  });
  const beforeUsage = await expiration();
  await readCodexUsage("usage-after-verification");
  const afterUsage = await expiration();
  ok(
    "a Codex usage refresh keeps the expired login warning by id and never offers that account",
    beforeUsage.alarm && beforeUsage.expired && beforeUsage.hidden &&
      afterUsage.alarm && afterUsage.expired && afterUsage.hidden,
    JSON.stringify({ beforeUsage, afterUsage }),
  );
  await page.evaluate(async () => {
    window.__CODEX_VERDICTS__ = [["codex-beta-2222", true]];
    await verifyAccounts(accountProvider("codex"));
    window.__CODEX_VERDICTS__ = [];
    delete window.__ANSWER__.codex_account_list;
    window.__CODEX_ACCOUNTS__.accounts.reverse();
  });

  // Synthetic / non-person actions must NOT bypass person_only gate.
  await page.evaluate(() => {
    document.getElementById("codex-switch-now").click();
    const select = document.getElementById("codex-autoswitch");
    asAgentPress(() => {
      select.value = "auto";
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
  });
  await page.waitForFunction(() => window.__CODEX_HAND_LOG__.length >= 2 &&
    !accountProvider("codex").state.applying && settingsMutationsInFlight === 0);
  const nonPerson = await page.evaluate(() => ({
    handLog: [...(window.__CODEX_HAND_LOG__ ?? [])],
    applies: (window.__CODEX_SWITCH_APPLIES__ ?? []).length,
    active: window.__CODEX_ACCOUNTS__?.active,
    selectValue: document.getElementById("codex-autoswitch")?.value,
    selectDisabled: document.getElementById("codex-autoswitch")?.disabled,
    nowDisabled: document.getElementById("codex-switch-now")?.disabled,
  }));
  ok(
    "agent select change and non-person click do not send person hand and keep controls operational after refusal",
    nonPerson.applies === 0 &&
      nonPerson.active === "codex-alpha-1111" &&
      nonPerson.selectValue === "ask" &&
      nonPerson.handLog.some(([cmd, , hand]) => cmd === "set_codex_autoswitch_mode" && hand === "agent") &&
      nonPerson.handLog.some(([cmd, , hand]) => cmd === "apply_codex_account_switch" && hand === "none") &&
      nonPerson.handLog.every(([, , hand]) => hand !== "person") &&
      !nonPerson.selectDisabled && !nonPerson.nowDisabled,
    JSON.stringify(nonPerson),
  );

  // Keep the native options in the page so the keyboard works without an OS
  // popup on macOS. selectOption would dispatch an untrusted change.
  await page.evaluate(() => {
    window.__CODEX_HAND_LOG__ = [];
    const select = document.getElementById("codex-autoswitch");
    select.size = select.options.length;
  });
  const chooseCodexMode = async (key, mode) => {
    await page.press("#codex-autoswitch", key);
    await page.waitForFunction((mode) =>
      window.__CODEX_HAND_LOG__.some(([cmd, value]) => cmd === "set_codex_autoswitch_mode" && value === mode) &&
      settingsMutationsInFlight === 0, mode);
  };
  await chooseCodexMode("Home", "off");
  const codexOff = await page.evaluate(() => ({
    handLog: [...(window.__CODEX_HAND_LOG__ ?? [])],
    noteShown: !document.getElementById("codex-switch-note").hidden,
    value: document.getElementById("codex-autoswitch").value,
  }));
  await chooseCodexMode("End", "auto");
  const codexAuto = await page.evaluate(async ({ plan }) => {
    const held = window.__CODEX_ACCOUNTS__;
    window.__CODEX_SWITCH_PLAN__ = plan;
    await refreshAccounts(accountProvider("codex"));
    const noteShown = !document.getElementById("codex-switch-note").hidden;
    await new Promise((done) => setTimeout(done, 80));
    const seen = {
      noteShown,
      chose: window.__CODEX_HAND_LOG__.filter(([cmd, mode]) => cmd === "set_codex_autoswitch_mode" && mode === "auto").at(-1)?.[2],
      applied: window.__CODEX_HAND_LOG__.filter(([cmd]) => cmd === "apply_codex_account_switch").map(([, token, hand]) => `${token} ${hand}`),
      value: document.getElementById("codex-autoswitch").value,
    };
    // The scenes below start from the first login again.
    window.__CODEX_ACCOUNTS__ = held;
    window.__CODEX_SWITCH_APPLIES__ = [];
    return seen;
  }, { plan: codexPlan("auto", codexSwitchDecision, "tok-codex-auto-1") });
  ok(
    "mode select commits via set_codex_autoswitch_mode; off and auto show no ask proposal, and auto is carried out by the beat's own hand, once",
    codexOff.handLog[0]?.[0] === "set_codex_autoswitch_mode" &&
      codexOff.handLog[0]?.[1] === "off" &&
      codexOff.handLog[0]?.[2] === "person" && codexAuto.chose === "person" &&
      !codexOff.noteShown && codexOff.value === "off" && !codexOff.handLog.some(([cmd]) => cmd === "apply_codex_account_switch") &&
      !codexAuto.noteShown && codexAuto.applied.join() === "tok-codex-auto-1 program" && codexAuto.value === "auto",
    JSON.stringify({ codexOff, codexAuto }),
  );

  // Back to ask mode: dismissal hides the current token, keeps hidden on re-read, and reappears on a new token.
  await chooseCodexMode("ArrowUp", "ask");
  await page.evaluate(({ plan }) => {
    document.getElementById("codex-autoswitch").removeAttribute("size");
    window.__CODEX_SWITCH_PLAN__ = plan;
    return refreshAccounts(accountProvider("codex"));
  }, { plan: codexPlan("ask", codexSwitchDecision, "tok-codex-dismiss-1") });
  await page.waitForFunction(() => !document.getElementById("codex-switch-note").hidden);
  await page.click("#codex-switch-dismiss");
  await page.waitForFunction(() => document.getElementById("codex-switch-note").hidden);
  const afterDismissReread = await page.evaluate(async ({ samePlan, freshPlan }) => {
    window.__CODEX_SWITCH_PLAN__ = samePlan;
    await refreshAccounts(accountProvider("codex"));
    const sameHidden = document.getElementById("codex-switch-note").hidden;
    window.__CODEX_SWITCH_PLAN__ = freshPlan;
    await refreshAccounts(accountProvider("codex"));
    const freshShown = !document.getElementById("codex-switch-note").hidden;
    return { sameHidden, freshShown, applies: (window.__CODEX_SWITCH_APPLIES__ ?? []).length };
  }, {
    samePlan: codexPlan("ask", codexSwitchDecision, "tok-codex-dismiss-1"),
    freshPlan: codexPlan("ask", codexSwitchDecision, "tok-codex-accept-2"),
  });
  ok(
    "dismissing hides the current token across re-reads and reappears only when a new token arrives",
    afterDismissReread.sameHidden && afterDismissReread.freshShown && afterDismissReread.applies === 0,
    JSON.stringify(afterDismissReread),
  );

  // Real person click on #codex-switch-now applies with current token + person hand, refreshes list & bar & agents.
  const forcedBefore = await page.evaluate(() => {
    window.__CODEX_HAND_LOG__ = [];
    window.__AGENTS_REFRESHES__ = 0;
    const prevAgents = window.__ANSWER__.list_agents;
    window.__ANSWER__.list_agents = () => {
      window.__AGENTS_REFRESHES__ += 1;
      return prevAgents ? prevAgents() : [];
    };
    return window.__CODEX_USAGE_FORCED__ ?? 0;
  });
  await page.click("#codex-switch-now");
  await page.waitForFunction((before) => accountProvider("codex").state.report.active === "codex-beta-2222" &&
    document.getElementById("codex-switch-note").hidden &&
    window.__CODEX_USAGE_FORCED__ > before && window.__AGENTS_REFRESHES__ > 0, forcedBefore);
  const accepted = await page.evaluate((before) => ({
    handLog: [...(window.__CODEX_HAND_LOG__ ?? [])],
    active: accountProvider("codex").state.report.active,
    noteHidden: document.getElementById("codex-switch-note").hidden,
    forcedDelta: (window.__CODEX_USAGE_FORCED__ ?? 0) - before,
    agentRefreshes: window.__AGENTS_REFRESHES__ ?? 0,
    toastText: document.querySelector(".toast:last-of-type")?.textContent ?? "",
  }), forcedBefore);
  ok(
    "explicit real-person click applies current backend token via apply_codex_account_switch, updates active account, forces codex_usage & agents refresh, and never discloses email/token",
    accepted.handLog[0]?.[0] === "apply_codex_account_switch" &&
      accepted.handLog[0]?.[1] === "tok-codex-accept-2" &&
      accepted.handLog[0]?.[2] === "person" &&
      accepted.active === "codex-beta-2222" &&
      accepted.noteHidden &&
      accepted.forcedDelta >= 1 &&
      accepted.agentRefreshes >= 1 &&
      !accepted.toastText.includes("@") &&
      !accepted.toastText.includes("tok-codex-accept-2"),
    JSON.stringify(accepted),
  );

  // After cooldown the same account and usage can yield the very same proposal.
  // A third login has expired. Only verification reports that, never the list.
  const third = "codex-gamma-3333";
  await page.evaluate(({ accounts, plan, third }) => {
    accounts.accounts.push({ id: third, label: "Third", added_at: 3, signed_in: true });
    window.__CODEX_ACCOUNTS__ = accounts;
    window.__ANSWER__.codex_account_list = () => structuredClone(window.__CODEX_ACCOUNTS__);
    window.__CODEX_VERDICTS__ = [[third, false]];
    window.__CODEX_SWITCH_PLAN__ = plan;
    return refreshAccounts(accountProvider("codex"));
  }, { accounts: codexAccounts, plan: codexPlan("ask", codexSwitchDecision, "tok-codex-accept-2"), third });
  await page.waitForSelector(`#codex-account-list [data-account-row="${third}"] .account-alarm`);
  const beforeAccept = await expiration(third);
  await page.click("#codex-switch-now");
  await page.waitForFunction(() => !accountProvider("codex").state.applying &&
    accountProvider("codex").state.report.active === window.__CODEX_ACCOUNTS__.active);
  const again = await page.evaluate(() => ({
    active: accountProvider("codex").state.report.active,
    count: window.__CODEX_SWITCH_APPLIES__.filter(({ token }) => token === "tok-codex-accept-2").length,
  }));
  ok(
    "the same Codex proposal after cooldown can be accepted again exactly once",
    again.active === "codex-beta-2222" && again.count === 2,
    JSON.stringify(again),
  );

  const afterAccept = await expiration(third);
  const from = "codex-beta-2222";
  const next = { id: third, room_percent: 90, unfit: null, next_reset_ms: null };
  await page.evaluate(async (plan) => {
    window.__CODEX_SWITCH_PLAN__ = plan;
    await refreshAccountUsage(accountProvider("codex"));
    delete window.__ANSWER__.codex_account_list;
    window.__CODEX_VERDICTS__ = [];
  }, codexPlan("ask", { ...codexSwitchDecision, from, to: third }, "offer-third", {
    active: from, next, fitness: [{ id: from, room_percent: 7, unfit: null }, next],
  }));
  const later = await expiration(third);
  ok(
    "accepting a Codex switch keeps the third login expired and excludes it from later proposals",
    beforeAccept.alarm && beforeAccept.expired && !beforeAccept.hidden &&
      again.active === from && afterAccept.alarm && afterAccept.expired &&
      later.alarm && later.expired && later.hidden,
    JSON.stringify({ beforeAccept, afterAccept, later }),
  );

  // Apply failure keeps controls operational and refreshes plan.
  await page.evaluate(({ accounts, plan, freshPlan }) => {
    window.__CODEX_ACCOUNTS__ = JSON.parse(JSON.stringify(accounts));
    window.__CODEX_SWITCH_PLAN__ = plan;
    window.__CODEX_PLAN_AFTER_REFUSAL__ = freshPlan;
    return refreshAccounts(accountProvider("codex"));
  }, {
    accounts: codexAccounts,
    plan: codexPlan("ask", codexSwitchDecision, "tok-codex-fail-1"),
    freshPlan: codexPlan("ask", codexSwitchDecision, "tok-codex-recovered-2"),
  });
  await page.waitForFunction(() => accountProvider("codex").state.offered === "tok-codex-fail-1");
  await page.click("#codex-switch-now");
  await page.waitForFunction(() => accountProvider("codex").state.offered === "tok-codex-recovered-2");
  const afterApplyFailure = await page.evaluate(() => {
    delete window.__CODEX_PLAN_AFTER_REFUSAL__;
    return {
      tried: window.__CODEX_SWITCH_APPLIES__.at(-1)?.token,
      offered: accountProvider("codex").state.offered,
      active: accountProvider("codex").state.report.active,
      selectEnabled: !document.getElementById("codex-autoswitch").disabled,
      nowEnabled: !document.getElementById("codex-switch-now").disabled,
      dismissEnabled: !document.getElementById("codex-switch-dismiss").disabled,
      noteShown: !document.getElementById("codex-switch-note").hidden,
    };
  });
  ok(
    "apply_codex_account_switch failure leaves account unchanged, refreshes plan, and keeps all user controls operational",
    afterApplyFailure.tried === "tok-codex-fail-1" &&
      afterApplyFailure.offered === "tok-codex-recovered-2" &&
      afterApplyFailure.active === "codex-alpha-1111" &&
      afterApplyFailure.selectEnabled &&
      afterApplyFailure.nowEnabled &&
      afterApplyFailure.dismissEnabled &&
      afterApplyFailure.noteShown,
    JSON.stringify(afterApplyFailure),
  );

  // Stale / error / wait / picked states & failure recovery + narrow keyboard + i18n.
  const statesAndNarrow = await page.evaluate(async ({ accounts, waitPlan, pickedPlan, staleActivePlan }) => {
    window.__CODEX_ACCOUNTS__ = accounts;
    window.__CODEX_SWITCH_PLAN__ = waitPlan;
    await refreshAccounts(accountProvider("codex"));
    const waitSeen = {
      shown: !document.getElementById("codex-switch-note").hidden,
      nowHidden: document.getElementById("codex-switch-now").hidden,
      dismissHidden: document.getElementById("codex-switch-dismiss").hidden,
      said: document.getElementById("codex-switch-said").textContent,
    };
    window.__CODEX_SWITCH_PLAN__ = pickedPlan;
    await refreshAccounts(accountProvider("codex"));
    const pickedSeen = {
      shown: !document.getElementById("codex-switch-note").hidden,
      nowHidden: document.getElementById("codex-switch-now").hidden,
      said: document.getElementById("codex-switch-said").textContent,
    };
    window.__CODEX_SWITCH_PLAN__ = staleActivePlan;
    await refreshAccounts(accountProvider("codex"));
    const staleHidden = document.getElementById("codex-switch-note").hidden;

    window.__FAIL__.add("codex_account_usage");
    await refreshAccounts(accountProvider("codex"));
    const errorState = {
      noteHidden: document.getElementById("codex-switch-note").hidden,
      selectEnabled: !document.getElementById("codex-autoswitch").disabled,
    };
    window.__FAIL__.delete("codex_account_usage");
    return { waitSeen, pickedSeen, staleHidden, errorState };
  }, {
    accounts: codexAccounts,
    waitPlan: codexPlan("ask", { kind: "wait", until_ms: Date.now() + 420_000, minutes: 7 }, "tok-wait"),
    pickedPlan: codexPlan("ask", { kind: "stay", why: "picked" }, "tok-picked", { pickedAtMs: Date.now() - 60_000 }),
    staleActivePlan: codexPlan("ask", codexSwitchDecision, "tok-stale", { active: "codex-other-9999" }),
  });
  ok(
    "wait, picked, stale-active, and plan-error states behave safely and keep user controls operational",
    statesAndNarrow.waitSeen.shown && statesAndNarrow.waitSeen.nowHidden &&
      statesAndNarrow.waitSeen.dismissHidden && statesAndNarrow.waitSeen.said.includes("7") &&
      statesAndNarrow.pickedSeen.shown && statesAndNarrow.pickedSeen.nowHidden &&
      /한도/.test(statesAndNarrow.pickedSeen.said) && !/벽/.test(statesAndNarrow.pickedSeen.said) &&
      statesAndNarrow.staleHidden &&
      statesAndNarrow.errorState.noteHidden && statesAndNarrow.errorState.selectEnabled,
    JSON.stringify(statesAndNarrow),
  );

  // Narrow viewport (320px) + keyboard interaction + 5-locale translations.
  await page.setViewportSize({ width: 320, height: 720 });
  await page.evaluate(({ accounts, plan }) => {
    window.__CODEX_ACCOUNTS__ = accounts;
    window.__CODEX_SWITCH_PLAN__ = plan;
    return refreshAccounts(accountProvider("codex"));
  }, { accounts: codexAccounts, plan: codexPlan("ask", codexSwitchDecision, "tok-codex-narrow-1") });
  await page.waitForFunction(() => !document.getElementById("codex-switch-note").hidden);
  await page.focus("#codex-switch-dismiss");
  const narrow = await page.evaluate(() => {
    const selectEl = document.getElementById("codex-autoswitch");
    const noteEl = document.getElementById("codex-switch-note");
    const select = selectEl.getBoundingClientRect();
    const note = noteEl.getBoundingClientRect();
    const now = document.getElementById("codex-switch-now").getBoundingClientRect();
    const dismiss = document.getElementById("codex-switch-dismiss").getBoundingClientRect();
    const locales = {};
    const saved = locale;
    for (const code of ["ko", "en", "ja", "zh", "es"]) {
      setLocale(code, { refresh: false, persist: false });
      locales[code] = {
        hint: document.querySelector('[data-i18n="settings.codexAccounts.autoSwitchFollow"]')?.textContent ?? "",
        dismiss: document.getElementById("codex-switch-dismiss")?.textContent ?? "",
        said: document.getElementById("codex-switch-said")?.textContent ?? "",
      };
    }
    setLocale(saved, { refresh: false, persist: false });
    return {
      selectOverflow: selectEl.scrollWidth > selectEl.clientWidth + 1,
      noteOverflow: noteEl.scrollWidth > noteEl.clientWidth + 1,
      selectVisible: select.width > 0 && select.height > 0 && select.right <= window.innerWidth + 1,
      noteVisible: note.width > 0 && note.height > 0 && note.right <= window.innerWidth + 1,
      nowVisible: now.width > 0 && now.height > 0 && now.right <= window.innerWidth + 1,
      dismissVisible: dismiss.width > 0 && dismiss.height > 0 && dismiss.right <= window.innerWidth + 1,
      focusedId: document.activeElement?.id ?? null,
      locales,
    };
  });
  await page.keyboard.press("Enter");
  await page.waitForFunction(() => document.getElementById("codex-switch-note").hidden);
  ok(
    "narrow 320px keeps controls unwrapped-clipped, keyboard focus/Enter dismisses, and all 5 locales translate Codex auto-switch copy",
    !narrow.selectOverflow && !narrow.noteOverflow &&
      narrow.selectVisible && narrow.noteVisible && narrow.nowVisible && narrow.dismissVisible &&
      narrow.focusedId === "codex-switch-dismiss" &&
      new Set(Object.values(narrow.locales).map((l) => l.hint)).size === 5 &&
      new Set(Object.values(narrow.locales).map((l) => l.dismiss)).size === 5,
    JSON.stringify(narrow),
  );

  // ---- 7. Antigravity's automatic switch is the person's to choose ------
  // Its command is person-only like Codex's: a choice that names no hand is
  // refused, and the drop-down falls back to what was saved.
  await page.evaluate(() => {
    window.__ANTIGRAVITY_HANDS__ = [];
    window.__ANSWER__.set_antigravity_autoswitch_mode = (args, options) => {
      const hand = options?.headers?.["zerocode-hand"] ?? null;
      window.__ANTIGRAVITY_HANDS__.push([args.mode, hand]);
      if (hand !== "person") throw new Error("person-only: set_antigravity_autoswitch_mode");
      return { revision: 1, antigravity_autoswitch_mode: args.mode };
    };
    const select = document.getElementById("antigravity-autoswitch");
    select.size = select.options.length;
  });
  await page.press("#antigravity-autoswitch", "End");
  await page.waitForFunction(() => window.__ANTIGRAVITY_HANDS__.length > 0 && settingsMutationsInFlight === 0);
  const antigravityMode = await page.evaluate(() => ({
    hands: window.__ANTIGRAVITY_HANDS__,
    kept: document.getElementById("antigravity-autoswitch").value,
  }));
  ok(
    "the automatic switch the person chose for Antigravity says the person's hand and is kept",
    JSON.stringify(antigravityMode) === JSON.stringify({ hands: [["auto", "person"]], kept: "auto" }),
    JSON.stringify(antigravityMode),
  );

  await page.close();
}
