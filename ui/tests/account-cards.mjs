// The account cards of 설정 → AI 제공자 계정: one promise, asked of every provider that keeps several logins.
//
// Each scene runs once per row of `CARDS` and works through what a person sees and presses and what the backend is
// asked — never through the window's own functions, so the same scene runs on any version of the window. A promise
// only one card keeps is the bug this file is for: what was written twice was fixed once.
const CARDS = [
  {
    id: "claude",
    card: "account",
    held: "__ACCOUNTS__",
    lists: "claude_accounts",
    verify: "verify_claude_accounts",
    relogin: "relogin_claude_account",
  },
  {
    id: "codex",
    card: "codex-account",
    held: "__CODEX_ACCOUNTS__",
    lists: "codex_account_list",
    verify: "verify_codex_accounts",
    relogin: "relogin_codex_account",
  },
];

export async function testAccountCards(browser, origin, standBackend, ok) {
  const page = await browser.newPage();
  await standBackend(page);
  await page.goto(`${origin}/index.html`);
  await page.waitForFunction(() => typeof BOUND !== "undefined" && BOUND.size > 0);

  // What every scene reads and does on a card. `rows` leads with the machine's own login.
  await page.evaluate(() => {
    const settled = () => new Promise((done) => setTimeout(done, 60));
    const list = (one) => document.getElementById(`${one.card}-list`);
    window.__CARD__ = {
      settled,
      list,
      login: (id, extra = {}) =>
        ({ id, email: `${id}@example.test`, label: `${id}@example.test`, signed_in: true, added_at: 1, ...extra }),
      // Leaving the pane and coming back is what makes the window read a card again.
      open: async () => {
        setSettingsOpen(true);
        showSettingsPane("general");
        showSettingsPane("provider-accounts");
        await settled();
      },
      rows: (one) => [...list(one).querySelectorAll(".account-row")].map((row) => ({
        name: row.querySelector(".agent-row-name").textContent,
        says: row.querySelector(".agent-row-cmd").textContent,
        alarmed: row.classList.contains("is-alarmed"),
        chosen: row.querySelector(".account-pick").getAttribute("aria-pressed") === "true",
      })),
    };
  });
  const onEach = async (scene) => {
    const said = {};
    for (const card of CARDS) said[card.id] = await page.evaluate(scene, card);
    return said;
  };
  const every = (said, holds) => Object.keys(said).length === CARDS.length && Object.values(said).every(holds);
  const same = (one, other) => JSON.stringify(one) === JSON.stringify(other);

  // ---- what was read of a login stands until something newer is ------------
  const picked = await onEach(async (one) => {
    const { login, open, rows, list, settled } = window.__CARD__;
    window[one.held] = { accounts: [login("one"), login("two"), login("dead")], active: "one", can_add: true };
    let checks = 0;
    window.__ANSWER__[one.verify] = () => {
      checks += 1;
      return [["one", true], ["two", true], ["dead", false]];
    };
    await open();
    const before = rows(one);
    list(one).querySelectorAll(".account-pick")[2].click();
    await settled();
    const after = rows(one);
    delete window.__ANSWER__[one.verify];
    return { before, after, checks };
  });
  ok(
    "picking an account keeps what the CLI said of every login on its row, and does not start the CLI again for each of them",
    every(picked, ({ before, after, checks }) => checks === 1 && before.length === 4 &&
      same(before.map((row) => row.chosen), [false, true, false, false]) &&
      same(after.map((row) => row.chosen), [false, false, true, false]) &&
      same(before.map((row) => row.alarmed).slice(1), [false, false, true]) &&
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
    every(unread, ({ before, after, add }) => before.length === 3 && same(before, after) && add),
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
    every(late, ({ before, after }) => before.length === 3 && same(before, after)),
    JSON.stringify(late),
  );

  // ---- one fact, one sentence, in five languages ---------------------------
  const sentences = await onEach(async (one) => {
    const { login, open, rows } = window.__CARD__;
    const note = () => document.getElementById(`${one.card}-note`).textContent;
    const spoken = locale;
    const said = {};
    window.__ANSWER__[one.verify] = () => [["out", null], ["dead", false]];
    for (const code of ["ko", "en", "ja", "zh", "es"]) {
      await setLocale(code, { persist: false });
      window[one.held] = { accounts: [login("out", { signed_in: false }), login("dead")], active: "dead", can_add: true };
      await open();
      const [own, out, dead] = rows(one);
      window[one.held] = { accounts: [], can_add: true };
      await open();
      const none = note();
      window[one.held] = { accounts: [], can_add: false };
      await open();
      said[code] = { own: own.name, out: out.says, dead: dead.says, none, noProgram: note().replace(one.id, "…") };
    }
    delete window.__ANSWER__[one.verify];
    await setLocale(spoken, { persist: false });
    return said;
  });
  ok(
    "the cards call the machine's own login, a missing login, an ended one, an empty list and a missing program by the same sentence in all five languages, and a missing login is answered by the button on its row",
    every(sentences, (said) => same(said, sentences.claude) &&
      Object.values(said).every((words) => Object.values(words).every(Boolean))) &&
      new Set(Object.values(sentences.claude).map((words) => words.out)).size === 5 &&
      sentences.claude.ko.out.includes("다시 로그인") && !sentences.claude.ko.out.includes("지우"),
    JSON.stringify(sentences),
  );

  // ---- a sign-in that ended gives its buttons back --------------------------
  // 「다시 로그인」 holds its own button and 「계정 추가」 while the browser is out. However it ended, both are the
  // person's again: a row that keeps its node keeps a lock nobody takes off.
  const signedInAgain = await onEach(async (one) => {
    const { login, open, list, settled } = window.__CARD__;
    window[one.held] = { accounts: [login("one")], active: "one", can_add: true };
    await open();
    const again = () => list(one).querySelectorAll(".account-row")[1].querySelector(".account-relogin");
    const add = document.getElementById(`${one.card}-add`);
    const said = {};
    for (const [ended, answer] of [
      ["finished", () => structuredClone(window[one.held])],
      ["refused", () => { throw new Error("the browser was closed"); }],
    ]) {
      let release;
      const browserOut = new Promise((done) => { release = done; });
      window.__ANSWER__[one.relogin] = () => browserOut.then(answer);
      again().click();
      await settled();
      const locked = again().disabled && add.disabled;
      release();
      await settled();
      said[ended] = { locked, relogin: !again().disabled, add: !add.disabled };
    }
    delete window.__ANSWER__[one.relogin];
    return said;
  });
  ok(
    "a sign-in again that finished or was refused gives back its own button and 「계정 추가」",
    every(signedInAgain, (ends) => ["finished", "refused"]
      .every((ended) => ends[ended].locked && ends[ended].relogin && ends[ended].add)),
    JSON.stringify(signedInAgain),
  );

  await page.close();
}
