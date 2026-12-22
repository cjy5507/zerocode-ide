// The account cards of 설정 → AI 제공자 계정: one promise, asked of every provider that keeps several logins.
//
// Each scene runs once per row of `CARDS` and works through what a person sees and presses and what the backend is
// asked — never through the window's own functions, so the same scene runs on any version of the window. A promise
// only one card keeps is the bug this file is for: what was written twice was fixed once.
//
// What a card has no command for is something its CLI cannot do, and the scene about it is not asked of that card.
// `own` is the row for the machine's own login, which agy has none of: it keeps one login for the whole machine.
const CARDS = [
  {
    id: "claude",
    name: "Claude",
    program: "claude",
    own: true,
    card: "account",
    held: "__ACCOUNTS__",
    lists: "claude_accounts",
    verify: "verify_claude_accounts",
    figure: "claude_usage",
    usage: "claude_account_usage",
    strip: "account",
    apply: "claude_autoswitch_apply",
    setMode: "set_claude_autoswitch_mode",
    does: {
      add: "add_claude_account",
      relogin: "relogin_claude_account",
      pick: "select_claude_account",
      remove: "remove_claude_account",
    },
  },
  {
    id: "codex",
    name: "Codex",
    program: "codex",
    own: true,
    card: "codex-account",
    held: "__CODEX_ACCOUNTS__",
    lists: "codex_account_list",
    verify: "verify_codex_accounts",
    figure: "codex_usage",
    usage: "codex_account_usage",
    strip: "codex",
    apply: "apply_codex_account_switch",
    setMode: "set_codex_autoswitch_mode",
    does: {
      add: "add_codex_account",
      relogin: "relogin_codex_account",
      pick: "select_codex_account",
      remove: "remove_codex_account",
    },
  },
  {
    id: "antigravity",
    name: "Antigravity",
    program: "agy",
    card: "antigravity-account",
    held: "__ANTIGRAVITY_ACCOUNTS__",
    lists: "antigravity_accounts",
    figure: "antigravity_usage",
    usage: "antigravity_account_usage",
    strip: "antigravity",
    apply: "apply_antigravity_account_switch",
    setMode: "set_antigravity_autoswitch_mode",
    does: {
      pick: "select_antigravity_account",
      remove: "remove_antigravity_account",
    },
  },
];
const VERIFIED = CARDS.filter((one) => one.verify);
const WITH_OWN = CARDS.filter((one) => one.own);

// A plan carries every field the backend always sends; a scene names only what it moves. One that left the switch's
// clock out would read as a switch somebody had just made.
const givePlans = () => {
  window.__PLAN__ = ({ mode = "ask", ...moved } = {}) => ({
    mode, active: "one", decision: { kind: "stay", why: mode === "off" ? "off" : "room" }, fitness: [], next: null,
    walled: [], landing: "one", panes: [], token: "tok", last_switch_ms: null, cooldown_until_ms: null,
    failed_recently: [], picked_at_ms: null, now_ms: Date.now(), ...moved,
  });
};

export async function testAccountCards(browser, origin, standBackend, ok) {
  const page = await browser.newPage();
  await standBackend(page);
  await page.addInitScript(givePlans);
  await page.goto(`${origin}/index.html`);
  await page.waitForFunction(() => typeof BOUND !== "undefined" && BOUND.size > 0);

  // What every scene reads and does on a card. `lines` are the saved logins in their order; the machine's own login
  // stands above them, on the cards that have one.
  await page.evaluate(() => {
    const settled = () => new Promise((done) => setTimeout(done, 60));
    const list = (one) => document.getElementById(`${one.card}-list`);
    const lines = (one) => [...list(one).querySelectorAll(".account-row")].slice(one.own ? 1 : 0);
    const read = (row) => ({
      name: row.querySelector(".agent-row-name").textContent,
      says: row.querySelector(".agent-row-cmd").textContent,
      used: row.querySelector(".account-gauge").textContent,
      alarmed: row.classList.contains("is-alarmed"),
      chosen: row.querySelector(".account-pick").getAttribute("aria-pressed") === "true",
    });
    window.__CARD__ = {
      settled,
      list,
      lines,
      login: (id, extra = {}) =>
        ({ id, email: `${id}@example.test`, label: `${id}@example.test`, signed_in: true, ...extra }),
      ofMachine: { system_label: "own@example.test · Acme", system_kind: "oauth" },
      reading: (one, account, used) => ({
        provider: one.id, session: { used_percent: used, window_minutes: 300, resets_at: null }, weekly: null,
        fable_weekly: null, updated_at: Date.now(), error: null, status: "ok", account,
      }),
      // Leaving the pane and coming back is what makes the window read a card again.
      open: async () => {
        setSettingsOpen(true);
        showSettingsPane("general");
        showSettingsPane("provider-accounts");
        await settled();
      },
      rows: (one) => lines(one).map(read),
      own: (one) => read(list(one).querySelector(".account-row")),
    };
  });
  const onEach = async (scene, cards = CARDS) => {
    const said = {};
    for (const card of cards) said[card.id] = await page.evaluate(scene, card);
    return said;
  };
  // A promise asked of one card alone would be no promise of this file.
  const every = (said, holds) => Object.keys(said).length > 1 &&
    CARDS.filter((one) => one.id in said).every((one) => holds(said[one.id], one));
  // Read away from the card, a sentence says whose login it is; the rest of it is one sentence for every provider.
  const alike = (sentence, one, claudes) => sentence.includes(one.name) && sentence.replace(one.name, "Claude") === claudes;
  const same = (one, other) => JSON.stringify(one) === JSON.stringify(other);

  // ---- what was read of a login stands until something newer is ------------
  const picked = await onEach(async (one) => {
    const { login, open, rows, lines, settled } = window.__CARD__;
    window[one.held] = { accounts: [login("one"), login("two"), login("dead")], active: "one", can_add: true };
    let checks = 0;
    window.__ANSWER__[one.verify] = () => {
      checks += 1;
      return [["one", true], ["two", true], ["dead", false]];
    };
    await open();
    const before = rows(one);
    lines(one)[1].querySelector(".account-pick").click();
    await settled();
    const after = rows(one);
    delete window.__ANSWER__[one.verify];
    return { before, after, checks };
  }, VERIFIED);
  ok(
    "picking an account keeps what the CLI said of every login on its row, and does not start the CLI again for each of them",
    every(picked, ({ before, after, checks }) => checks === 1 &&
      same(before.map((row) => row.chosen), [true, false, false]) &&
      same(after.map((row) => row.chosen), [false, true, false]) &&
      same(before.map((row) => row.alarmed), [false, false, true]) &&
      before.every((row, at) => after[at].says === row.says && after[at].alarmed === row.alarmed)),
    JSON.stringify(picked),
  );

  const unread = await onEach(async (one) => {
    const { login, open, rows } = window.__CARD__;
    window[one.held] = { accounts: [login("one"), login("two")], active: "one", can_add: true };
    await open();
    const before = rows(one);
    window.__FAIL__.add(one.lists);
    await open();
    window.__FAIL__.delete(one.lists);
    return { before, after: rows(one), add: !document.getElementById(`${one.card}-add`).disabled };
  });
  ok(
    "a list that could not be read leaves the rows and 「계정 추가」 as they stood: an empty card would say the logins are gone",
    every(unread, ({ before, after, add }) => before.length === 2 && same(before, after) && add),
    JSON.stringify(unread),
  );

  const late = await onEach(async (one) => {
    const { login, open, rows, settled } = window.__CARD__;
    const older = { accounts: [login("one")], active: "one", can_add: true };
    window[one.held] = { accounts: [login("one"), login("two")], active: "two", can_add: true };
    let release;
    const slow = new Promise((done) => { release = () => done(older); });
    let asks = 0;
    window.__ANSWER__[one.lists] = () => {
      asks += 1;
      return asks === 1 ? slow : structuredClone(window[one.held]);
    };
    await open();
    await open();
    const before = rows(one);
    release();
    await settled();
    delete window.__ANSWER__[one.lists];
    return { before, after: rows(one) };
  });
  ok(
    "a list that was asked for first and answers last does not land on the newer one",
    every(late, ({ before, after }) => before.length === 2 && same(before, after)),
    JSON.stringify(late),
  );

  // ---- one fact, one sentence, in five languages ---------------------------
  const sentences = await onEach(async (one) => {
    const { login, open, rows, own } = window.__CARD__;
    const note = () => document.getElementById(`${one.card}-note`).textContent;
    const spoken = locale;
    const said = {};
    for (const code of ["ko", "en", "ja", "zh", "es"]) {
      await setLocale(code, { persist: false });
      window[one.held] = {
        accounts: [login("out", { signed_in: false }), login("dead", { login_expired: true })], active: "dead", can_add: true,
      };
      await open();
      const [out, dead] = rows(one);
      said[code] = { out: out.says, dead: dead.says, ...(one.own && { own: own(one).name }) };
      window[one.held] = { accounts: [], can_add: true };
      await open();
      if (one.own) said[code].none = note();
      window[one.held] = { accounts: [], can_add: false };
      await open();
      said[code].noProgram = note().replace(one.program, "…");
    }
    await setLocale(spoken, { persist: false });
    return said;
  });
  ok(
    "the cards call the machine's own login, a missing login, an ended one, an empty list and a missing program by the same sentence in all five languages, and a missing login is answered by the button on its row",
    every(sentences, (said) => Object.entries(said).every(([code, words]) =>
      Object.entries(words).every(([fact, sentence]) => sentence && sentence === sentences.claude[code][fact]))) &&
      new Set(Object.values(sentences.claude).map((words) => words.out)).size === 5 &&
      sentences.claude.ko.out.includes("다시 로그인") && !sentences.claude.ko.out.includes("지우"),
    JSON.stringify(sentences),
  );

  // ---- a login is drawn the same way whichever provider it is ---------------
  // Who it is, where it belongs, what it has used, what can be done to it. An account nobody is using says its own
  // last reading, one that was never read says that, and the machine's own login — read by nothing but the bar —
  // says the bar's figure while it is the chosen one, never the figure of the account that was just left.
  const drawn = await onEach(async (one) => {
    const { login, ofMachine, open, lines, rows, own, list, settled } = window.__CARD__;
    const reading = (account, used) => window.__CARD__.reading(one, account, used);
    const fitness = [{ id: "one", room_percent: 88, unfit: null }, { id: "two", room_percent: 66, unfit: null },
      { id: "new", room_percent: null, unfit: "unknown" }];
    window[one.held] = { accounts: [login("one"), login("two"), login("new")], active: "one", ...ofMachine, can_add: true };
    window.__ANSWER__[one.usage] = () => ({
      accounts: [["one", reading("one", 12)], ["two", reading("two", 34)], ["new", null]]
        .map(([id, usage]) => ({ id, usage, fetching: false })),
      plan: window.__PLAN__({ mode: "off", active: window[one.held].active ?? null, fitness }), fetching: false,
    });
    window.__ANSWER__[one.figure] = () => ({ usage: reading("one", 12), fetching: false });
    await refreshProviderUsage(usageProvider(one.id), false);
    await open();
    const parts = lines(one).map((row) =>
      [...row.querySelectorAll("*")].filter((node) => !node.closest("svg")).map((node) => `${node.tagName}.${node.className}`));
    const said = { parts, used: rows(one).map((row) => row.used) };
    if (one.own) {
      // Back to the machine's own login: the bar still holds the account that was left until its new reading lands.
      let land;
      const landed = new Promise((done) => { land = done; });
      window.__ANSWER__[one.figure] = () => landed.then(() => ({ usage: reading(null, 47), fetching: false }));
      said.idle = own(one).used;
      list(one).querySelector(".account-pick").click();
      await settled();
      said.left = own(one).used;
      land();
      await settled();
      said.own = own(one).used;
      window.__ANSWER__[one.figure] = () =>
        ({ usage: { ...reading(null, 47), session: null, status: "error", error: "no answer" }, fetching: false });
      await refreshProviderUsage(usageProvider(one.id), false);
      await settled();
      said.failed = own(one).used;
    }
    delete window.__ANSWER__[one.usage];
    delete window.__ANSWER__[one.figure];
    return said;
  });
  // A CLI that cannot sign one login in again has no button for it, and no other difference.
  const partsOf = (one) => drawn.claude.parts.map((row) =>
    row.filter((part) => one.does.relogin || part !== "BUTTON.account-relogin"));
  ok(
    "a login is one row on every card: its name, its second line, its own usage and its buttons, in the same parts; an account never read says so, and the machine's own login says the bar's figure while it is chosen, that it could not be read when it could not, and never the figure of the account that was left",
    every(drawn, ({ used }) => same(used, drawn.claude.used) && used[0].includes("12%") && used[0].includes("88%") &&
      used[1].includes("34%") && used[1].includes("66%") && used[2].length > 0 && !used[2].includes("%")) &&
      CARDS.every((one) => same(drawn[one.id].parts, partsOf(one))) &&
      drawn.claude.parts.every((row) => row.filter((part) => part.includes("account-gauge")).length === 1) &&
      WITH_OWN.every(({ id }) => drawn[id].idle === "" && drawn[id].left === "" && drawn[id].own.includes("47%") &&
        drawn[id].failed.length > 0 && drawn[id].failed === drawn.claude.failed && ![drawn[id].own, drawn[id].used[2]].includes(drawn[id].failed)),
    JSON.stringify(drawn),
  );

  // ---- the bar says whose figure it shows, and who is next ------------------
  // A new pane opens as the account whose number stands on the bar, so the number carries its name; the machine's own
  // login is no saved one, and its number stands alone.
  const onBar = await onEach(async (one) => {
    const { login, open, reading, settled } = window.__CARD__;
    const word = (part) => {
      const at = document.getElementById(`${usageProvider(one.id).prefix}-${part}`);
      return at && !at.hidden ? at.textContent : null;
    };
    window[one.held] = { accounts: [login("one"), login("two")], active: "one", can_add: true };
    const next = { id: "two", room_percent: 66, unfit: null };
    const fitness = [{ id: "one", room_percent: 88, unfit: null }, next];
    const plans = (moved) => {
      window.__ANSWER__[one.usage] = () => ({ accounts: [], fetching: false, plan: window.__PLAN__({ fitness, ...moved }) });
    };
    const reads = async (account) => {
      window.__ANSWER__[one.figure] = () => ({ usage: reading(one, account, 12), fetching: false });
      await refreshProviderUsage(usageProvider(one.id), true);
      await settled();
      return { whose: word("account"), next: word("next") };
    };
    plans({ next });
    await open();
    const said = { saved: await reads("one"), nobodys: await reads(null) };
    // Nothing saved is in use and the switch is off: no login comes after it, and none is missing either.
    plans({ mode: "off", active: null });
    said.off = await reads(null);
    delete window.__ANSWER__[one.usage];
    delete window.__ANSWER__[one.figure];
    return said;
  });
  ok(
    "the bar names the saved login its figure belongs to and the one the switch would go to next, in the same words for every provider, and names nobody beside a figure that is no saved login's",
    every(onBar, ({ saved, nobodys, off }) => saved.whose === "one" && nobodys.whose === null &&
      saved.next?.includes("66%") && saved.next === onBar.claude.saved.next && same(off, { whose: null, next: null })),
    JSON.stringify(onBar),
  );

  // ---- a login that ended says so, whoever found out ------------------------
  // The CLI answers from what is stored here, so a login its server has ended still looks fine to it: only the last
  // use of that login knows. The mark comes and goes with the beat's reading while the card is open, and a CLI that
  // gave no answer is no evidence either way.
  const ended = await onEach(async (one) => {
    const { login, open, rows, settled } = window.__CARD__;
    window[one.held] = { accounts: [login("one"), login("two")], active: "one", can_add: true };
    let gone = false;
    window.__ANSWER__[one.usage] = () => ({
      accounts: ["one", "two"].map((id) => ({ id, login_expired: gone && id === "two", usage: null, fetching: false })),
      plan: window.__PLAN__({ mode: "off" }),
      fetching: false,
    });
    const two = () => rows(one)[1];
    const beat = async (is) => {
      gone = is;
      await refreshProviderUsage(usageProvider(one.id), false);
      await settled();
      return two();
    };
    const said = {};
    for (const [name, verdict] of one.verify ? [["alive", true], ["unanswered", null]] : [["unasked"]]) {
      if (one.verify) window.__ANSWER__[one.verify] = () => [["one", true], ["two", verdict]];
      await open();
      said[name] = { before: two(), over: await beat(true), back: await beat(false) };
    }
    if (one.verify) delete window.__ANSWER__[one.verify];
    delete window.__ANSWER__[one.usage];
    return said;
  });
  ok(
    "a login its last use found ended says so on its row, with no figure beside it, whatever the CLI answers from what it has stored, and takes that back when a reading works again",
    every(ended, (said) => Object.values(said).every(({ before, over, back }) =>
      !before.alarmed && over.alarmed && over.says.length > 0 && over.used === "" && same(before, back))),
    JSON.stringify(ended),
  );

  // ---- nobody chose yet is not this machine's login -------------------------
  // On a new install claude runs in this app's own empty home until somebody picks. The card marked 「이 기계의
  // 로그인」 as the one in use, and a press on the row already marked does nothing: it could not be picked at all.
  const unchosen = await page.evaluate(async (one) => {
    const { open, own, list, settled } = window.__CARD__;
    const seen = () => ({ chosen: own(one).chosen, note: document.getElementById(`${one.card}-note`).textContent });
    window[one.held] = { accounts: [], nothing_chosen: true, can_add: true };
    let picks = 0;
    window.__ANSWER__.use_system_claude_login = () => {
      picks += 1;
      return (window[one.held] = { accounts: [], can_add: true });
    };
    await open();
    const before = seen();
    list(one).querySelector(".account-pick").click();
    await settled();
    delete window.__ANSWER__.use_system_claude_login;
    return { before, after: seen(), picks };
  }, CARDS[0]);
  ok(
    "where nobody has chosen a login the card marks none and says so, and 「이 기계의 로그인」 can be picked",
    unchosen.picks === 1 && !unchosen.before.chosen && unchosen.after.chosen &&
      unchosen.before.note.length > 0 && unchosen.before.note !== unchosen.after.note,
    JSON.stringify(unchosen),
  );

  const own = await onEach(async (one) => {
    const { login, ofMachine, open, own } = window.__CARD__;
    window[one.held] = { accounts: [login("one")], active: "one", ...ofMachine, can_add: true };
    await open();
    return { ...own(one), note: document.getElementById(`${one.card}-note`).textContent };
  }, WITH_OWN);
  ok(
    "「이 기계의 로그인」 says whose login it is on every card, chosen or not: it is one of the logins to choose between",
    every(own, (row) => row.name === own.claude.name && row.says === "own@example.test · Acme" && !row.chosen && !row.alarmed),
    JSON.stringify(own),
  );

  // `CODEX_HOME` can name another folder than `~/.codex`, and a pane or a terminal may run codex on one of its own: said
  // of the whole machine, both sentences would be wrong there.
  const folder = await page.evaluate(async (one) => {
    const { ofMachine, open, own, list, settled } = window.__CARD__;
    const report = { accounts: [], can_add: true, system_home: "~/work/.codex" };
    window[one.held] = report;
    await open();
    const { says, alarmed } = own(one);
    window[one.held] = { ...report, ...ofMachine };
    await open();
    list(one).querySelector(".account-logout").click();
    await settled();
    const asked = document.getElementById("ask-body").textContent;
    document.getElementById("ask-no").click();
    return { says, alarmed, asked };
  }, CARDS.find((one) => one.id === "codex"));
  ok(
    "Codex's own login is the one in the folder it was read from: the row that has none and the question before signing out name that folder",
    folder.alarmed && folder.says.includes("~/work/.codex") && folder.asked.includes("~/work/.codex"),
    JSON.stringify(folder),
  );
  const follow = (one) => own[one.id].note.replaceAll(one.program, "·");
  ok(
    "what a pick does to the panes already open is one sentence under every card whose panes follow it, with the program's own name in it, and Codex's says what its own home keeps back",
    WITH_OWN.every((one) => own[one.id].note.includes(one.program) && follow(one).startsWith(own.claude.note.replaceAll("claude", "·"))) &&
      own.codex.note.includes("이 기계의 로그인") && !own.claude.note.includes("이 기계의 로그인"),
    JSON.stringify(own),
  );

  const empty = await onEach(async (one) => {
    window[one.held] = { accounts: [], can_add: true };
    await window.__CARD__.open();
    return document.getElementById(`${one.card}-note`).textContent;
  });
  ok(
    "an empty list says this machine's own login goes on being used only on a card that has one: agy's says how the first login is kept",
    WITH_OWN.every((one) => empty[one.id] === empty.claude) && empty.claude.includes("이 기계의 로그인") &&
      empty.antigravity.includes("계정 추가") && !empty.antigravity.includes("이 기계의 로그인"),
    JSON.stringify(empty),
  );

  // ---- an agent's look at the card hears no address -------------------------
  // The rows are the one place a whole address stands, for the person who keeps the logins. An agent that looks at
  // this window still tells the rows apart, by the short name the bar and the notices use.
  const heard = await onEach(async (one) => {
    const { login, ofMachine, open, list } = window.__CARD__;
    window[one.held] = { accounts: [login("one"), login("two")], active: "one", ...ofMachine, can_add: true };
    await open();
    const { lookId, controls } = selfActLook();
    const names = (which) => controls.filter(({ id }) => selfActNode(lookId, id).matches(which)).map(({ name }) => name);
    return {
      shown: list(one).textContent.includes("one@example.test"),
      every: names(`#${one.card}-list *`),
      rows: names(`#${one.card}-list .account-pick`),
      drawn: list(one).childElementCount,
    };
  });
  ok(
    "a look at the card names every login and button on it and carries no address, though the rows show them to the person",
    every(heard, ({ shown, every: names, rows, drawn }) => shown && drawn > 1 && rows.length === drawn &&
      new Set(rows).size === drawn && names.length > drawn && names.every((name) => name && !name.includes("@"))),
    JSON.stringify(heard),
  );

  // ---- a press is seen where it was pressed ---------------------------------
  // The switch behind a pick can take seconds. The pressed row says it is on its way; the mark moves only when the
  // backend has really moved, and a second press in the meantime is not a second switch.
  const pressed = await onEach(async (one) => {
    const { login, open, rows, lines, settled } = window.__CARD__;
    window[one.held] = { accounts: [login("one"), login("two"), login("three")], active: "one", can_add: true };
    await open();
    let release;
    const slow = new Promise((done) => { release = done; });
    let asks = 0;
    window.__ANSWER__[one.does.pick] = ({ id }) => {
      asks += 1;
      return slow.then(() => (window[one.held] = { ...window[one.held], active: id }));
    };
    const pick = (at) => lines(one)[at].querySelector(".account-pick").click();
    const before = rows(one);
    pick(1);
    await settled();
    const during = rows(one);
    pick(2);
    release();
    await settled();
    delete window.__ANSWER__[one.does.pick];
    return { before, during, after: rows(one), asks };
  });
  const chosenRow = (rows) => rows.findIndex((row) => row.chosen);
  ok(
    "the pressed row says it is switching and the others do not, the mark waits for the backend, and a press meanwhile starts nothing",
    every(pressed, ({ before, during, after, asks }) => asks === 1 &&
      during.every((row, at) => (row.says !== before[at].says) === (at === 1)) &&
      during[1].says === pressed.claude.during[1].says && during[1].says.length > 0 &&
      chosenRow(before) === 0 && chosenRow(during) === 0 && chosenRow(after) === 1 && after[1].says === before[1].says),
    JSON.stringify(pressed),
  );

  // The backend has moved the login before the pick has answered, so a beat can land in between with a plan for the new
  // one. That is the pick's own news, not a switch somebody else made.
  const crossed = await onEach(async (one) => {
    const { login, open, lines, settled } = window.__CARD__;
    let standing = window.__PLAN__();
    window.__ANSWER__[one.usage] = () => ({ accounts: [], plan: standing, fetching: false });
    window[one.held] = { accounts: [login("one"), login("two")], active: "one", can_add: true };
    await open();
    let release;
    const slow = new Promise((done) => { release = done; });
    window.__ANSWER__[one.does.pick] = ({ id }) =>
      slow.then(() => (window[one.held] = { ...window[one.held], active: id, switched: { moved: 1 } }));
    lines(one)[1].querySelector(".account-pick").click();
    standing = window.__PLAN__({ active: "two", token: "two", last_switch_ms: 1000 });
    await refreshProviderUsage(usageProvider(one.id), false);
    await settled();
    release();
    await settled();
    delete window.__ANSWER__[one.does.pick];
    delete window.__ANSWER__[one.usage];
    return [...document.querySelectorAll(".toast[data-switch-receipt]")].map((receipt) => {
      receipt.remove();
      return receipt.querySelector(".toast-text").textContent;
    });
  });
  ok(
    "a pick is told by one receipt, though a beat that already names the new login lands before the pick has answered",
    every(crossed, (receipts) => receipts.length === 1 && receipts[0].includes("two")),
    JSON.stringify(crossed),
  );

  // ---- a login made in another terminal --------------------------------------
  // Nothing tells this window of it. Coming back to the window is when the card is read again.
  const returned = await onEach(async (one) => {
    const { login, open, rows, settled } = window.__CARD__;
    window.__ANSWER__[one.usage] = () => ({ accounts: [], plan: null, fetching: false });
    window[one.held] = { accounts: [login("one")], active: "one", can_add: true };
    await open();
    window[one.held] = { ...window[one.held], accounts: [login("one"), login("two")] };
    let asks = 0;
    window.__IPC_LOG__ = (command) => { if (command === one.lists) asks += 1; };
    const comeBack = async () => {
      asks = 0;
      window.dispatchEvent(new Event("focus"));
      await settled();
      return asks;
    };
    const said = { open: await comeBack(), rows: rows(one).length };
    setSettingsOpen(false);
    said.closed = await comeBack();
    delete window.__IPC_LOG__;
    delete window.__ANSWER__[one.usage];
    return said;
  });
  ok(
    "coming back to the window reads the list of every card on screen again, once, and asks for none while the page is closed",
    every(returned, (said) => same(said, { open: 1, rows: 2, closed: 0 })),
    JSON.stringify(returned),
  );

  // ---- a sign-in that ended gives its buttons back --------------------------
  // One browser is out at a time, so while it is, every button of the card that would open another is closed.
  // However it ended, they are the person's again: a row that keeps its node keeps a lock nobody takes off.
  const signedInAgain = await onEach(async (one) => {
    const { login, open, lines, list, settled } = window.__CARD__;
    window[one.held] = { accounts: [login("one"), login("two")], active: "one", can_add: true };
    await open();
    const again = () => lines(one)[0].querySelector(".account-relogin");
    const opens = () => [...list(one).querySelectorAll(".account-relogin"), document.getElementById(`${one.card}-add`)];
    const said = {};
    for (const [ended, answer] of [
      ["finished", () => structuredClone(window[one.held])],
      ["refused", () => { throw new Error("the browser was closed"); }],
    ]) {
      let release;
      const browserOut = new Promise((done) => { release = done; });
      window.__ANSWER__[one.does.relogin] = () => browserOut.then(answer);
      again().click();
      await settled();
      const closed = opens().map((button) => button.disabled);
      release();
      await settled();
      said[ended] = { closed, after: opens().map((button) => button.disabled) };
    }
    delete window.__ANSWER__[one.does.relogin];
    return said;
  }, CARDS.filter((one) => one.does.relogin));
  ok(
    "while a sign-in is out every 「다시 로그인」 and 「계정 추가」 of its card is closed, and once it finished or was refused they are all open again",
    every(signedInAgain, (ends) => ["finished", "refused"].every((ended) => ends[ended].closed.length > 2 &&
      ends[ended].closed.every(Boolean) && !ends[ended].after.some(Boolean))),
    JSON.stringify(signedInAgain),
  );

  // ---- a login that moved takes along everything that was read off it -------
  // The bar's figure is one login's, and the agent rows' 「로그인 필요」 was read off the login that just moved. A
  // refusal moved nothing: the list alone is read again. Only a sign-in is news about a login, so only a sign-in
  // starts the CLI to ask whether it takes them.
  const moved = await onEach(async (one) => {
    const { login, open, lines, settled } = window.__CARD__;
    const asks = [];
    window.__IPC_LOG__ = (command, args) => { asks.push(args?.force ? `${command} forced` : command); };
    const asked = (what) => asks.filter((said) => said === what).length;
    const button = (name) => lines(one)[1].querySelector(name);
    const presses = {
      add: () => document.getElementById(`${one.card}-add`).click(),
      relogin: () => button(".account-relogin").click(),
      pick: () => button(".account-pick").click(),
      remove: async () => {
        button(".account-drop").click();
        await settled();
        document.getElementById("ask-yes").click();
      },
    };
    const said = {};
    for (const name of Object.keys(one.does)) {
      for (const ended of ["done", "refused"]) {
        window[one.held] = { accounts: [login("one"), login("two")], active: "one", can_add: true };
        await open();
        if (ended === "refused") window.__FAIL__.add(one.does[name]);
        asks.length = 0;
        await presses[name]();
        await settled();
        window.__FAIL__.delete(one.does[name]);
        said[`${name} ${ended}`] = {
          did: asked(one.does[name]),
          figure: asked(`${one.figure} forced`),
          usage: asks.some((what) => what.startsWith(one.usage)),
          agents: asked("list_agents"),
          verify: asked(one.verify),
          list: asked(one.lists) > 0,
        };
      }
    }
    delete window.__IPC_LOG__;
    return said;
  });
  ok(
    "adding, signing in again, picking and removing each read the bar's figure, every account's usage and the agent rows again — once — and a refusal reads only the list; the CLI is asked about its logins after a sign-in alone",
    every(moved, (said) => Object.entries(said).every(([press, after]) => {
      const done = press.endsWith("done");
      const signedIn = done && /^(add|relogin)/.test(press);
      return after.did === 1 && after.figure === (done ? 1 : 0) && after.usage === done &&
        after.agents === (done ? 1 : 0) && after.verify === (signedIn ? 1 : 0) && (done || after.list);
    })),
    JSON.stringify(moved),
  );

  // ---- a proposal to switch is one proposal, whoever's logins they are ------
  // Said once as a notice wherever the person is, and on the card for as long as it stands. 「닫기」, a login that turns
  // out dead, a reading that failed and 「끔」 each take it back everywhere at once; a yes that was refused meets the
  // proposal that stands by then; and a yes that was taken is answered by a receipt and the new login on the card.
  const proposals = await onEach(async (one) => {
    const { login, open, rows, settled } = window.__CARD__;
    const part = (name) => document.getElementById(`${one.strip}-switch-${name}`);
    const near = { kind: "switch", from: "one", to: "two", reason: { near_limit: { window: "session", used_percent: 93 } } };
    const fitness = [{ id: "one", room_percent: 7, unfit: null }, { id: "two", room_percent: 90, unfit: null }];
    const plan = (token, active = "one", decision = near) => window.__PLAN__({ token, active, decision, fitness });
    let standing;
    window.__ANSWER__[one.usage] = () => ({ accounts: [], plan: standing, fetching: false });
    const asks = [];
    window.__IPC_LOG__ = (command, args) => { asks.push(args?.token ? `${command} ${args.token}` : command); };
    let words = "";
    const seen = () => {
      const strip = part("note").hidden ? "" : part("said").textContent;
      words ||= strip;
      const bar = document.getElementById(`${usageProvider(one.id).prefix}-next`);
      return {
        strip,
        answers: ["now", "dismiss"].map((name) => Boolean(part(name) && !part(name).hidden && !part(name).disabled)),
        notices: [...document.querySelectorAll(".toast .toast-text")].filter((said) => said.textContent === words).length,
        barWaits: bar?.textContent.includes(t("usage.nextAsk", "확인 기다림")),
        chosen: rows(one).findIndex((row) => row.chosen),
      };
    };
    const beat = async (next) => {
      standing = next;
      await refreshProviderUsage(usageProvider(one.id), false);
      await settled();
      return seen();
    };
    // The CLI said so when it was asked, or — where it cannot be asked — the last use of that login did.
    const dead = async (is) => {
      if (one.verify) window.__ANSWER__[one.verify] = () => [["one", true], ["two", !is]];
      else window[one.held] = { ...window[one.held], accounts: [login("one"), login("two", { login_expired: is })] };
      await open();
      return seen();
    };
    // 「지금 바꾸기」, taken as `answer` takes it: what the receipts say then.
    const yes = async (answer) => {
      for (const receipt of document.querySelectorAll(".toast[data-switch-receipt]")) receipt.remove();
      window.__ANSWER__[one.apply] = answer;
      part("now").click();
      await settled();
      return [...document.querySelectorAll(".toast[data-switch-receipt] .toast-text")].map((receipt) => receipt.textContent);
    };
    const said = {};
    // A beat that moved nothing asks for no list — with this machine's own login chosen too, which the plan calls null
    // and the list does not name at all.
    window[one.held] = { accounts: [login("one"), login("two")], can_add: true };
    standing = plan("own", null, { kind: "stay", why: "unknown" });
    await open();
    asks.length = 0;
    await beat(standing);
    const idleLists = asks.filter((asked) => asked === one.lists).length;
    const unsaved = { strip: words, bar: document.getElementById(`${usageProvider(one.id).prefix}-next`)?.textContent ?? "" };
    words = "";
    window[one.held] = { ...window[one.held], active: "one" };
    standing = plan("resting", "one", { kind: "stay", why: "room" });
    await open();
    setSettingsOpen(false);
    said.away = await beat(plan("first"));
    await open();
    said.card = seen();
    part("dismiss")?.click();
    await settled();
    said.closed = seen();
    said.sameAgain = await beat(plan("first"));
    said.newer = await beat(plan("second"));
    said.dead = await dead(true);
    said.alive = await dead(false);
    window.__FAIL__.add(one.usage);
    await open();
    window.__FAIL__.delete(one.usage);
    said.unread = seen();
    said.read = await beat(plan("third"));
    await yes(() => {
      standing = plan("fourth");
      throw new Error("the proposal moved on");
    });
    said.refused = seen();
    const receipts = await yes(() => {
      window[one.held] = { ...window[one.held], active: "two" };
      standing = plan("fifth", "two", { kind: "stay", why: "cooldown" });
      return null;
    });
    said.taken = seen();
    const applied = asks.filter((asked) => asked.startsWith(one.apply)).map((asked) => asked.split(" ")[1]);
    // The backend moves the chosen login by itself too: the card follows on the beat, with nobody opening it again.
    window[one.held] = { ...window[one.held], active: "one" };
    said.followed = await beat(plan("sixth"));
    asks.length = 0;
    const mode = document.getElementById(`${one.strip}-autoswitch`);
    const choose = async (value) => {
      mode.value = value;
      mode.dispatchEvent(new Event("change", { bubbles: true }));
      await settled();
      return seen();
    };
    said.off = await choose("off");
    const reread = asks.filter((asked) => asked === one.usage).length;
    await choose("ask");
    // The list could not be read after a yes: the receipt still names the login the yes was for.
    const unlisted = await yes(() => {
      window.__FAIL__.add(one.lists);
      return null;
    });
    window.__FAIL__.delete(one.lists);
    delete window.__IPC_LOG__;
    for (const command of [one.usage, one.verify, one.apply]) delete window.__ANSWER__[command];
    return { said, words, receipts, unlisted, applied, reread, idleLists, unsaved };
  });
  ok(
    "while the login in use is no saved one the card says the switch waits for one, in the same words on every card, and the bar names no next account",
    every(proposals, ({ unsaved }) => unsaved.strip.length > 0 && same(unsaved, proposals.claude.unsaved) && unsaved.bar === ""),
    JSON.stringify(proposals),
  );
  ok(
    "a proposal is one notice wherever the person is, naming whose login it is, and the same sentence with 「지금 바꾸기」 and 「닫기」 on the card, and closing it, a dead login, a failed reading and 「끔」 take it back from the card, the notice and the bar together",
    every(proposals, ({ said, words }, one) => alike(words, one, proposals.claude.words) &&
      ["away", "card", "newer", "alive", "read", "refused", "followed"].every((at) => said[at].strip === words &&
        said[at].answers.every(Boolean) && said[at].notices === 1 && said[at].barWaits === true) &&
      ["closed", "sameAgain", "dead", "unread", "taken", "off"].every((at) => said[at].strip === "" &&
        !said[at].answers.some(Boolean) && said[at].notices === 0 && said[at].barWaits === false)),
    JSON.stringify(proposals),
  );
  ok(
    "a yes carries its own proposal and is asked once: refused, the login stays and the newer proposal stands; taken, the card moves and one receipt says so, the list read again or not — and the card follows a login the backend moved by itself, and asks for no list on a beat that moved nothing",
    every(proposals, ({ said, receipts, unlisted, applied, reread, idleLists }, one) => same(applied, ["third", "fourth"]) &&
      said.refused.chosen === 0 && said.taken.chosen === 1 && said.followed.chosen === 0 && reread === 1 && idleLists === 0 &&
      receipts.length === 1 && receipts[0].includes("two") && alike(receipts[0], one, proposals.claude.receipts[0]) &&
      same(unlisted, receipts)),
    JSON.stringify(proposals),
  );

  // ---- 「자동」 is the beat's to carry out -----------------------------------
  // Nobody presses anything: the beat carries the plan out with the program's hand, once for as long as the plan
  // stands, and one that went away and is needed again is a new one. A switch the backend made between two beats is
  // told by the same receipt, once; a login that moved with no switch of the policy's behind it only moves the card.
  const beats = await onEach(async (one) => {
    const { login, open, rows, settled } = window.__CARD__;
    const near = { kind: "switch", from: "one", to: "two", reason: { near_limit: { window: "session", used_percent: 93 } } };
    const rest = { kind: "stay", why: "cooldown" };
    const fitness = [{ id: "one", room_percent: 7, unfit: null }, { id: "two", room_percent: 90, unfit: null }];
    const plan = (token, active, decision, switchedAt) =>
      window.__PLAN__({ mode: "auto", token, active, decision, last_switch_ms: switchedAt, fitness });
    let standing = plan("quiet", "one", rest, null);
    window.__ANSWER__[one.usage] = () => ({ accounts: [], plan: standing, fetching: false });
    const applies = [];
    window.__IPC_LOG__ = (command, args, options) => {
      if (command === one.apply) applies.push(`${args.token} ${options?.headers?.["zerocode-hand"]}`);
    };
    const receipts = () => [...document.querySelectorAll(".toast[data-switch-receipt] .toast-text")].map((said) => {
      said.closest(".toast").remove();
      return said.textContent;
    });
    const on = (active) => { window[one.held] = { accounts: [login("one"), login("two")], active, can_add: true }; };
    const beat = async (next = standing) => {
      standing = next;
      applies.length = 0;
      await refreshProviderUsage(usageProvider(one.id), false);
      await settled();
      return { applies: [...applies], receipts: receipts(), chosen: rows(one).findIndex((row) => row.chosen) };
    };
    const mode = document.getElementById(`${one.strip}-autoswitch`);
    const choose = async (value) => {
      mode.value = value;
      mode.dispatchEvent(new Event("change", { bubbles: true }));
      await settled();
    };
    on("one");
    await open();
    await choose("auto");
    receipts();
    const said = {};
    window.__ANSWER__[one.apply] = () => {
      on("two");
      standing = plan("rested", "two", rest, 1000);
      return null;
    };
    said.carried = await beat(plan("go", "one", near, null));
    said.stood = await beat();
    on("one");
    said.back = await beat(plan("calm", "one", rest, 1000));
    said.again = await beat(plan("go", "one", near, 1000));
    window.__ANSWER__[one.apply] = () => { throw new Error("the login would not start"); };
    on("one");
    said.refused = await beat(plan("go", "one", near, 1000));
    said.sameRefused = await beat();
    on("two");
    said.byBackend = await beat(plan("ledger", "two", rest, 2000));
    said.toldOnce = await beat();
    on("one");
    said.byBot = await beat(plan("bot", "one", rest, 2000));
    await choose("ask");
    delete window.__IPC_LOG__;
    for (const command of [one.usage, one.apply]) delete window.__ANSWER__[command];
    return said;
  });
  ok(
    "in 「자동」 the beat carries a plan out by itself on every card, with the program's hand: once while the plan stands, though it was refused, and again when it went away and came back — and nobody's press is claimed",
    every(beats, (said) => ["carried", "again", "refused"].every((at) => same(said[at].applies, ["go program"])) &&
      ["stood", "back", "sameRefused", "byBackend", "toldOnce", "byBot"].every((at) => said[at].applies.length === 0) &&
      said.carried.chosen === 1 && said.again.chosen === 1 && said.refused.chosen === 0),
    JSON.stringify(beats),
  );
  ok(
    "a switch nobody pressed for is told by one receipt that names the new login, whether the window's beat or the backend made it, and a login a bot moved only moves the card",
    every(beats, (said, one) => ["carried", "again", "byBackend"].every((at) => said[at].receipts.length === 1 &&
        said[at].receipts[0].includes("two") && alike(said[at].receipts[0], one, beats.claude.carried.receipts[0])) &&
      ["stood", "back", "refused", "sameRefused", "toldOnce", "byBot"].every((at) => said[at].receipts.length === 0) &&
      said.byBackend.chosen === 1 && said.byBot.chosen === 0),
    JSON.stringify(beats),
  );

  // ---- a gauge taken off the bar --------------------------------------------
  // The switch judges by the figures the beat reads, so it reads them for as long as there is a switch to judge.
  const unseen = await onEach(async (one) => {
    const { login, open, settled } = window.__CARD__;
    const mode = document.getElementById(`${one.strip}-autoswitch`);
    let asked = 0;
    window.__IPC_LOG__ = (command) => { if (command === one.figure) asked += 1; };
    const beat = async (value, active, ...logins) => {
      window[one.held] = { accounts: logins.map((id) => login(id)), active, can_add: true };
      window.__ANSWER__[one.usage] = () => ({
        accounts: logins.map((id) => ({ id, usage: null, fetching: false })), fetching: false,
        plan: window.__PLAN__({ mode: value, active }),
      });
      await open();
      mode.value = value;
      mode.dispatchEvent(new Event("change", { bubbles: true }));
      await settled();
      setSettingsOpen(false);
      asked = 0;
      askEveryProviderUsage();
      await settled();
      return asked;
    };
    const shown = statusBarItemEnabled(one.id);
    setStatusBarItem(one.id, false);
    const said = [
      await beat("auto", "one", "one", "two"), await beat("ask", "one", "one", "two"),
      await beat("off", "one", "one", "two"), await beat("ask", "one", "one"), await beat("ask", null, "one", "two"),
    ];
    setStatusBarItem(one.id, shown);
    delete window.__IPC_LOG__;
    delete window.__ANSWER__[one.usage];
    return said;
  });
  ok(
    "taking a gauge off the bar does not stop the switch judged by it: the beat still reads it while there is another login to go to and the switch is on, and not otherwise",
    every(unseen, (asked) => same(asked, [1, 1, 0, 0, 0])),
    JSON.stringify(unseen),
  );
  // Whether there is another login to go to is something a window has to be told, and one just opened has asked nobody.
  const opened = await browser.newPage();
  await standBackend(opened);
  await opened.addInitScript(givePlans);
  await opened.addInitScript((cards) => {
    for (const one of cards) {
      window.__ANSWER__[one.usage] = () => ({
        accounts: ["one", "two"].map((id) => ({ id, usage: null, fetching: false })), fetching: false,
        plan: window.__PLAN__(),
      });
    }
  }, CARDS);
  await opened.goto(`${origin}/index.html`);
  await opened.waitForFunction(() => typeof BOUND !== "undefined" && BOUND.size > 0);
  const unopened = await opened.evaluate(async (cards) => {
    const settled = () => new Promise((done) => setTimeout(done, 60));
    for (const one of cards) setStatusBarItem(one.id, false);
    await settled();
    const asked = Object.fromEntries(cards.map((one) => [one.id, 0]));
    window.__IPC_LOG__ = (command) => {
      const read = cards.find((one) => one.figure === command);
      if (read) asked[read.id] += 1;
    };
    for (let at = 0; at < 2; at += 1) {
      askEveryProviderUsage();
      await settled();
    }
    return asked;
  }, CARDS);
  await opened.close();
  ok(
    "a window whose cards nobody has opened yet reads a hidden gauge on its first beat and goes on reading it",
    every(unopened, (asked) => asked === 2),
    JSON.stringify(unopened),
  );

  // ---- a yes and the mode are the person's alone ----------------------------
  // The notice stands outside the settings pane, where nothing but its own mark keeps an agent's press off it.
  const hands = {};
  for (const one of CARDS) {
    await page.evaluate(async (one) => {
      const { login, open } = window.__CARD__;
      const near = { kind: "switch", from: "one", to: "two", reason: { near_limit: { window: "session", used_percent: 93 } } };
      const fitness = [{ id: "one", room_percent: 7, unfit: null }, { id: "two", room_percent: 90, unfit: null }];
      const plan = window.__PLAN__({ token: "whose", decision: near, fitness });
      window[one.held] = { accounts: [login("one"), login("two")], active: "one", can_add: true };
      window.__ANSWER__[one.usage] = () => ({ accounts: [], plan, fetching: false });
      window.__HANDS__ = [];
      window.__IPC_LOG__ = (command, args, options) => {
        if ([one.apply, one.setMode].includes(command)) window.__HANDS__.push(options?.headers?.["zerocode-hand"] ?? null);
      };
      window.__ANSWER__[one.apply] = () => { throw new Error("the proposal moved on"); };
      await open();
    }, one);
    const marked = await page.evaluate((one) => [
      document.getElementById(`${one.strip}-autoswitch`),
      document.getElementById(`${one.strip}-switch-now`),
      [...document.querySelectorAll(".toast .toast-action")].at(-1),
    ].map((control) => Boolean(control?.closest("[data-person-only]"))), one);
    await page.evaluate((one) => asAgentPress(() => document.getElementById(`${one.strip}-switch-now`).click()), one);
    await page.evaluate(() => window.__CARD__.settled());
    if (await page.isVisible(`#${one.strip}-switch-now`)) await page.click(`#${one.strip}-switch-now`);
    await page.evaluate(() => window.__CARD__.settled());
    hands[one.id] = await page.evaluate((one) => {
      delete window.__IPC_LOG__;
      delete window.__ANSWER__[one.usage];
      delete window.__ANSWER__[one.apply];
      return window.__HANDS__;
    }, one);
    hands[one.id] = { marked, said: hands[one.id] };
  }
  ok(
    "the mode, the card's 「지금 바꾸기」 and the notice's each carry the mark that keeps an agent's press off, and a press says whose hand it was",
    every(hands, ({ marked, said }) => same(marked, [true, true, true]) && same(said, ["agent", "person"])),
    JSON.stringify(hands),
  );

  // ---- what only agy's CLI does ---------------------------------------------
  // It keeps one login for the whole machine: the one it holds may never have been saved here, taking a saved one off
  // leaves it as it is, and no pane follows a pick. Its usage is read by running it, so while that is off a row says
  // so and not that nothing was ever read. Its sign-in wants a code back — and ends on the card like any other.
  const agys = await page.evaluate(async (one) => {
    const { login, open, rows, lines, settled } = window.__CARD__;
    const part = (id) => document.getElementById(id);
    const note = () => part(`${one.card}-note`).textContent;
    const holds = (current) => ({ signed_in: true, unread: false, account_id: null, ...current });
    window[one.held] = {
      accounts: [login("one")], active: "one", can_add: true, current: holds({ email: "one@example.test", saved: true }),
    };
    const unread = { provider: one.id, session: null, weekly: null, updated_at: Date.now(), error: null, status: "disabled", account: null };
    window.__ANSWER__[one.usage] = () => ({
      accounts: window[one.held].accounts.map(({ id }) => ({ id, active: false, usage: unread, fetching: false })),
      plan: window.__PLAN__({ mode: "off", token: "off" }),
      fetching: false,
    });
    await open();
    const said = { off: rows(one)[0].used, pick: note() };
    lines(one)[0].querySelector(".account-drop").click();
    await settled();
    said.taken = part("ask-body").textContent;
    part("ask-no").click();
    await settled();
    window[one.held] = { ...window[one.held], current: holds({ email: "new@example.test", saved: false }) };
    await open();
    said.unsaved = note();
    // Keeping the login the slot holds needs no agy on the PATH: only signing in does.
    const noProgram = async () => {
      window[one.held] = { ...window[one.held], can_add: false };
      await open();
      window[one.held] = { ...window[one.held], can_add: true };
      return note();
    };
    said.unsavedNoProgram = await noProgram();
    window[one.held] = { ...window[one.held], current: holds({ unread: true, saved: false }) };
    await open();
    said.unread = note();
    said.unreadNoProgram = await noProgram();
    const kept = window[one.held].accounts;
    window[one.held] = { ...window[one.held], accounts: [] };
    await open();
    said.neverSaved = note();
    window[one.held] = { ...window[one.held], accounts: kept };
    await open();
    said.save = part(`${one.card}-save`).textContent;

    const forced = [];
    window.__IPC_LOG__ = (command, args) => { if (command === one.figure && args?.force) forced.push(command); };
    const add = part(`${one.card}-add`);
    window.__ANSWER__.antigravity_login_start = () => ({ phase: "waiting", flow_id: "flow", url: "https://example.test/sign-in" });
    window.__ANSWER__.antigravity_login_complete = ({ pasted }) => {
      window[one.held] = {
        accounts: [login("one"), login("new")], active: "new", can_add: true, current: holds({ email: "new@example.test", saved: true }),
      };
      return { phase: pasted === "code" ? "signed_in" : "failed", flow_id: "flow" };
    };
    add.click();
    await settled();
    said.out = { closed: add.disabled, asks: !part("antigravity-login-panel").hidden && !part("antigravity-login-open").hidden };
    part("antigravity-login-code").value = "code";
    part("antigravity-login-submit").click();
    await settled();
    said.in = { closed: add.disabled, chosen: rows(one).findIndex((row) => row.chosen), forced: forced.length, code: part("antigravity-login-code").value };
    const seen = (id) => part(id).getClientRects().length > 0;
    const panel = () => [seen("antigravity-login-status"), seen("antigravity-login-cancel"), seen("antigravity-login-code")];
    said.over = panel();
    window.__ANSWER__.antigravity_login_cancel = () => ({ phase: "cancelled", flow_id: "flow" });
    add.click();
    await settled();
    said.waits = panel();
    part("antigravity-login-cancel").focus();
    part("antigravity-login-cancel").click();
    await settled();
    said.dropped = panel();
    said.focus = document.activeElement.id === add.id;
    delete window.__IPC_LOG__;
    for (const command of [one.usage, "antigravity_login_start", "antigravity_login_complete", "antigravity_login_cancel"]) {
      delete window.__ANSWER__[command];
    }
    return said;
  }, CARDS.find((one) => one.id === "antigravity"));
  ok(
    "agy's card says what is true of agy alone: usage reading is off, whose unsaved login the machine holds or that nobody knows whose it is now, and that taking a saved login off leaves the machine's as it is",
    agys.off.length > 0 && agys.off !== drawn.claude.used[2] && agys.pick.includes("agy") &&
      agys.unsaved.includes("new@example.test") && agys.taken.includes("one@example.test") && agys.taken.includes("agy") &&
      agys.unread.includes(agys.save) && !agys.unread.includes("저장되지 않은") &&
      agys.neverSaved.includes(agys.save) && agys.neverSaved.includes("저장되지 않은") &&
      agys.unsavedNoProgram === agys.unsaved && agys.unreadNoProgram === agys.unread,
    JSON.stringify(agys),
  );
  ok(
    "agy's sign-in closes 「계정 추가」 while it waits for the code, and the login it saved is on the card and in the bar's figure as soon as the CLI took the code",
    agys.out.closed && agys.out.asks && same(agys.in, { closed: false, chosen: 1, forced: 1, code: "" }),
    JSON.stringify(agys),
  );
  ok(
    "agy's sign-in asks for the code and can be called off only while it is under way: one that ended leaves its result, and one called off leaves nothing and hands the keyboard back to 「계정 추가」",
    same([agys.over, agys.waits, agys.dropped], [[true, false, false], [true, true, true], [false, false, false]]) && agys.focus,
    JSON.stringify(agys),
  );

  await page.close();
}
