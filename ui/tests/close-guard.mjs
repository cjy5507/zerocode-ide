import { openWindowTestPage, recordBootPhases, waitBootSettled } from "./window-boot.mjs";

/* 코디 판이 「갑자기 꺼짐」 (t-67936).
 *
 * 2026-10-21 13:2x the person: 「계속 꺼졋어 갑자기」. Two things had ended
 * their coordinators with no word on the screen. At 13:24:35 one tab the 12:37
 * restart had put back (`term:asleep:4`) closed by close-tab with two runs'
 * coordinators in it — the question before a close asks about a foreground
 * process alone, and this person had told it not to ask again — and six
 * workers lost their coordinator. At 05:05 and 12:37 the window restarted by
 * its own restart road, at a gap nobody was watching for.
 *
 * Two scenes, each on its own page and built from the window's own doors and a
 * fake ledger — nobody's pane, conversation or file is read:
 *
 *   close-guard     ① a tab holding two coordinators says so on its tip —
 *                      both seats and its folder (its name no longer leads
 *                      with 「코디 2 ·」, t-78107); a restored tab not
 *                      woken yet says it holds conversations to wake;
 *                   ② the person's × on it asks one line naming the seats —
 *                      with the running switch OFF, as theirs was — and
 *                      「취소」 keeps every pane;
 *                   ③ a click no hand made is refused outright, and said;
 *                   ④ 「탭 닫기」 ends both panes;
 *                   ⑤ a worker's tab asks the same way, a plain shell and a
 *                      tab not woken yet close without a word;
 *                   ⑥ every close leaves one black-box line — road, hand,
 *                      pointer, Computer Use, the seats by id, the outcome —
 *                      and no word a person wrote;
 *                   ⑦ the new words read in four catalogs.
 *   restart-notice  ① a restart door goes at once by the way out, never the
 *                      restart road itself, and stands no notice;
 *                   ② a wait's gap stands 「10초 뒤 1.1.86(으)로 다시
 *                      시작합니다 — 취소」 with the person's last key reported,
 *                      the beat's next line is said in place, and a key held
 *                      while it stands is said to the backend once a line;
 *                   ③ 「취소」 takes the line down and tells the backend;
 *                   ④ 「지금 다시 시작」 after the census's question goes at
 *                      once too;
 *                   ⑤ the window a restart started says which build it came
 *                      back as, once;
 *                   ⑥ the new words read in four catalogs.
 *
 * `ok` details carry the numbers the report quotes: questions asked before a
 * seat closed, panes ended, restarts gone with no notice. */

const SEATS = [
  { run: "run-4275", name: "ZO", generation: 3, term: 9601 },
  { run: "run-11955", name: "옆 런", generation: 2, term: 9602 },
];
const WORKER = { term: 9603, worker: "w-9603", task: "닫기 묻기 과업", task_id: "t-9603" };
const PERSON = "사람이-쓴-글";

export async function testCloseGuard({ browser, origin, ok, faults }) {
  const { page } = await openWindowTestPage(browser, origin, { faults });
  try {
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.waitForFunction(() => projectsRead);

    /* ---- the scene: two coordinators split in one tab, a worker, a shell, a tab not woken ---- */
    const ids = await page.evaluate(async ({ seats, worker, person }) => {
      setLocale("ko", { persist: false });
      const settle = (ms = 60) => new Promise((done) => setTimeout(done, ms));
      const A = activeWorktreePath;
      window.__LINES__ = [];
      window.__ANSWER__.log_window_error = (args) => {
        window.__LINES__.push(String(args?.message ?? ""));
        return null;
      };
      window.__ENDED__ = [];
      window.__ANSWER__.close_term = (args) => {
        window.__ENDED__.push(args?.term);
        return null;
      };
      // The person's own switch on 2026-10-21: never ask about running terminals.
      setConfirmCloseRunning(false);
      const agentPane = (term) => {
        mountTermTab(term, { agent: "Claude", worktree: A }, { placement: "tab", focus: false });
        paneAgents.set(term, "claude");
        return tabOfTerm(term);
      };
      const coord = agentPane(seats[0].term);
      tileTermPane(coord, seats[1].term, { agent: "Claude" }, "right", false, seats[0].term);
      paneAgents.set(seats[1].term, "claude");
      // Words a person wrote, where a careless line would pick them up.
      coord.paneTitles = { [seats[0].term]: `${person}-title` };
      panePrompts.set(seats[1].term, `${person}-prompt`);
      const working = agentPane(worker.term);
      mountTermTab(9604, { worktree: A }, { placement: "tab", focus: false });
      const plain = tabOfTerm(9604);
      const asleep = openStoredTab({
        id: 9605,
        root: { type: "leaf" },
        agents: { 0: { agent: "claude", key: "session_id", id: "8f0c1d52-0b7a-4c43-9d3e-5a1f2b3c4d5e" } },
        running: { 0: "claude" },
      }, A, "restore");
      window.__ANSWER__.coordinator_seats = () => seats.map((seat) => ({
        run: seat.run, name: seat.name, seat: true, term: seat.term, held: true,
        generation: seat.generation, vacated_ms: null,
      }));
      window.__LEDGER__ = [{
        run: seats[0].run, worker: worker.worker, agent: "claude", state: "working", ledger: "active",
        hearing: "heard", hearing_at: 1, checkout: A, term: worker.term, task: worker.task,
        task_id: worker.task_id, reported: false, failed: false, settled: false, session: null, at: 1,
        review: { verified: false, merged: false, deployed: false, written: false, author: null },
        review_since_ms: null, closed: null, asking: false, wall: null, model: null, effort: null,
        handed_in: null, kept: null, taken_over: false,
      }];
      // The ledger moved: what the window does on its own beat, until the seats and the worker have landed.
      for (let tries = 0; tries < 80 && !(coordinatorSeats.length === seats.length && paneLedger.get(worker.term)?.worker); tries += 1) {
        for (const listener of window.__LISTENERS__["ledger:changed"] ?? []) listener({ payload: Date.now() });
        await settle(25);
      }
      setActiveTab(coord.id);
      renderTabs();
      await window.__PAINTED__();
      await settle();
      return { coord: coord.id, worker: working.id, plain: plain.id, asleep: asleep.id, folder: basename(A) };
    }, { seats: SEATS, worker: WORKER, person: PERSON });

    /* ① — what the strip says of the tabs, before anything closes. */
    const strip = await page.evaluate(({ ids, seats }) => {
      const node = (id) => document.querySelector(`[data-tab="${CSS.escape(id)}"]`);
      const coordinator = t("agent.role.coordinator", "코디");
      return {
        coordLabel: node(ids.coord)?.querySelector(".tab-label")?.textContent ?? null,
        coordLead: `${coordinator} `,
        coordTip: node(ids.coord)?.dataset.tip ?? null,
        holds: t("terminal.holdsCoordinators", "코디 판 {{n}}개({{names}})", {
          n: 2, names: seats.map((seat) => seat.name).join("·"),
        }),
        asleepTip: node(ids.asleep)?.dataset.tip ?? null,
        stored: t("terminal.holdsStored", "다시 열 대화"),
        folder: ids.folder,
        roles: [...paneLeaves(tabs.find((tab) => tab.id === ids.coord)?.layout)].map((term) => paneRole(term)?.kind ?? null),
      };
    }, { ids, seats: SEATS });
    ok(
      "a tab holding two runs' coordinators names both seats and its folder on its tip, and its name on the strip leads with no role word (t-78107); a restored tab not woken yet says it holds conversations to wake (t-67936)",
      strip.roles.every((kind) => kind === "coordinator") &&
        strip.coordLabel !== null && !strip.coordLabel.startsWith(strip.coordLead) &&
        strip.coordTip?.includes(strip.holds) && strip.coordTip.includes(strip.folder) &&
        strip.asleepTip?.includes(strip.stored) && strip.asleepTip.includes(strip.folder),
      JSON.stringify(strip),
    );

    /* ② — the person's own × on the coordinators' tab, the running switch off. A press is
     * made only on what stands, so a window that already lost the tab says so in a check
     * rather than in a timeout. */
    const press = async (selector) => {
      if ((await page.locator(selector).count()) === 0) return false;
      await page.click(selector);
      return true;
    };
    const before = await page.evaluate(() => window.__LINES__.length);
    await press(`[data-tab="${ids.coord}"] .tab-close`);
    await page.waitForTimeout(150);
    const asked = await page.evaluate(({ ids, seats }) => {
      const held = t("terminal.holdsCoordinators", "코디 판 {{n}}개({{names}})", {
        n: 2, names: seats.map((seat) => seat.name).join("·"),
      });
      return {
        asked: !document.getElementById("ask-scrim").hidden,
        title: document.getElementById("ask-title").textContent,
        want: t("terminal.holdsTitle", "{{held}}가 들어 있습니다 — 닫을까요?", { held }),
        confirm: document.getElementById("ask-yes").textContent,
        wantConfirm: t("tab.close", "탭 닫기"),
        remember: !document.querySelector(".ask-remember")?.hidden,
        open: tabs.some((tab) => tab.id === ids.coord),
        ended: [...window.__ENDED__],
      };
    }, { ids, seats: SEATS });
    if (asked.asked) await press("#ask-no");
    await page.waitForTimeout(150);
    const kept = await page.evaluate(({ ids }) => ({
      open: tabs.some((tab) => tab.id === ids.coord),
      ended: [...window.__ENDED__],
      scrimDown: document.getElementById("ask-scrim").hidden,
    }), { ids });
    const keptLines = await page.evaluate((from) => window.__LINES__.slice(from), before);
    ok(
      "the person's × on a tab holding two coordinators asks one line naming both seats before anything ends — with 「도는 터미널에 대해 다시 묻지 않기」 on, as the person's was — and 「취소」 keeps both panes (t-67936: questions before a seat closes 0 → 1)",
      asked.asked && asked.title === asked.want && asked.confirm === asked.wantConfirm && !asked.remember &&
        asked.open && asked.ended.length === 0 &&
        kept.open && kept.ended.length === 0 && kept.scrimDown,
      JSON.stringify({ asked, kept, lines: keptLines }),
    );

    /* ③ — a click no hand made: refused, and said. */
    const synthetic = await page.evaluate(async ({ ids }) => {
      const settle = (ms = 80) => new Promise((done) => setTimeout(done, ms));
      const from = window.__LINES__.length;
      for (const note of document.querySelectorAll(".toast")) note.remove();
      document.querySelector(`[data-tab="${CSS.escape(ids.coord)}"] .tab-close`)?.click();
      await settle();
      const toast = [...document.querySelectorAll(".toast")].map((note) => note.textContent ?? "");
      return {
        asked: !document.getElementById("ask-scrim").hidden,
        open: tabs.some((tab) => tab.id === ids.coord),
        ended: [...window.__ENDED__],
        said: toast.some((words) => words.startsWith(t(
          "terminal.closeRefused", "사람 손이 아닌 입력이 탭을 닫으려 해서 막았습니다 — {{held}}", { held: "" },
        ).trim().replace(/—$/, "").trim())),
        lines: window.__LINES__.slice(from),
      };
    }, { ids });
    ok(
      "a close carried by an event no hand made — a script's click on the × — is refused outright when the tab holds a seat: no question, no pane ended, a toast and a black-box line saying so",
      !synthetic.asked && synthetic.open && synthetic.ended.length === 0 && synthetic.said &&
        synthetic.lines.length === 1 && synthetic.lines[0].includes("synthetic click") &&
        synthetic.lines[0].includes("refused"),
      JSON.stringify(synthetic),
    );

    /* ④ — 「탭 닫기」: both panes end. */
    await press(`[data-tab="${ids.coord}"] .tab-close`);
    await page.waitForTimeout(150);
    const confirmAsked = await page.evaluate(() => !document.getElementById("ask-scrim").hidden);
    if (confirmAsked) await press("#ask-yes");
    await page.waitForTimeout(200);
    const closed = await page.evaluate(({ ids, seats }) => ({
      open: tabs.some((tab) => tab.id === ids.coord),
      ended: [...window.__ENDED__].sort(),
      want: seats.map((seat) => seat.term).sort(),
    }), { ids, seats: SEATS });
    ok(
      "「탭 닫기」 answered, the tab goes and both coordinators' panes end",
      confirmAsked && !closed.open && JSON.stringify(closed.ended) === JSON.stringify(closed.want),
      JSON.stringify({ confirmAsked, ...closed }),
    );

    /* ⑤ — a worker's tab asks the same way; a plain shell and a tab not woken yet close without a word. */
    const others = await page.evaluate(async ({ ids, worker }) => {
      const settle = (ms = 120) => new Promise((done) => setTimeout(done, ms));
      const shown = () => !document.getElementById("ask-scrim").hidden;
      closeTab(ids.worker);
      await settle();
      const workerAsked = shown();
      const workerTitle = document.getElementById("ask-title").textContent;
      const workerWant = t("terminal.holdsTitle", "{{held}}가 들어 있습니다 — 닫을까요?", {
        held: t("terminal.holdsWorkers", "워커 판 {{n}}개({{names}})", { n: 1, names: worker.worker }),
      });
      if (workerAsked) document.getElementById("ask-no").click();
      await settle();
      const workerKept = tabs.some((tab) => tab.id === ids.worker);
      closeTab(ids.plain);
      await settle();
      const plainAsked = shown();
      const plainGone = !tabs.some((tab) => tab.id === ids.plain);
      closeTab(ids.asleep);
      await settle();
      const asleepAsked = shown();
      const asleepGone = !tabs.some((tab) => tab.id === ids.asleep);
      return { workerAsked, workerSays: workerTitle === workerWant, workerKept, plainAsked, plainGone, asleepAsked, asleepGone };
    }, { ids, worker: WORKER });
    ok(
      "a worker's tab asks the same one line naming the worker, while a plain shell and a restored tab not woken yet close without a word",
      others.workerAsked && others.workerSays && others.workerKept &&
        !others.plainAsked && others.plainGone && !others.asleepAsked && others.asleepGone,
      JSON.stringify(others),
    );

    /* ⑥ — the black box: one line a close, its road, its hand, its pointer, Computer Use, the seats by id. */
    const lines = await page.evaluate((from) => window.__LINES__.slice(from).filter((line) => line.startsWith("close tab ")), before);
    const coordLines = lines.filter((line) => line.startsWith(`close tab ${ids.coord} `));
    const read = {
      lines,
      kept: coordLines.some((line) => / by button · person click at \d+,\d+ · cu idle · holds coordinator run-4275, coordinator run-11955 → kept$/.test(line)),
      refused: coordLines.some((line) => line.includes(" by button · synthetic click") && line.endsWith("→ refused: no hand made the event")),
      closedAfter: coordLines.some((line) => / by button · person click at \d+,\d+ · cu idle · .* → close requested after asking$/.test(line)),
      worker: lines.some((line) => line.startsWith(`close tab ${ids.worker} by program`) && line.includes("holds worker w-9603") && line.endsWith("→ kept")),
      plain: lines.some((line) => line.startsWith(`close tab ${ids.plain} `) && line.endsWith("holds nothing → close requested")),
      asleep: lines.some((line) => line.startsWith(`close tab ${ids.asleep} `) && line.endsWith("holds stored conversations → close requested")),
      personWords: lines.some((line) => line.includes(PERSON) || line.includes(SEATS[1].name)),
    };
    ok(
      "every close of a terminal tab leaves one black-box line — the road (button, program), whose hand (person click, synthetic click), the pointer, Computer Use, the seats by run and worker id, the outcome — and no word a person wrote",
      read.kept && read.refused && read.closedAfter && read.worker && read.plain && read.asleep && !read.personWords &&
        coordLines.length === 3,
      JSON.stringify(read),
    );

    /* ⑦ — the new words in every catalogue. */
    const langs = await page.evaluate(() => {
      const KEYS = {
        "terminal.holdsCoordinators": "코디 판 {{n}}개({{names}})",
        "terminal.holdsWorkers": "워커 판 {{n}}개({{names}})",
        "terminal.holdsAgents": "에이전트 판 {{n}}개",
        "terminal.holdsStored": "다시 열 대화",
        "terminal.holdsTitle": "{{held}}가 들어 있습니다 — 닫을까요?",
        "terminal.closeRefused": "사람 손이 아닌 입력이 탭을 닫으려 해서 막았습니다 — {{held}}",
      };
      const found = {};
      for (const code of ["en", "ja", "zh", "es"]) {
        found[code] = Object.keys(KEYS).filter((key) => typeof CATALOG[code]?.[key] !== "string");
      }
      setLocale("ko", { persist: false });
      return found;
    });
    const missing = Object.entries(langs).flatMap(([code, list]) => list.map((key) => `${code}:${key}`));
    ok(
      "every new close word reads in English, Japanese, Chinese and Spanish, not in the Korean fallback",
      missing.length === 0,
      JSON.stringify({ missing }),
    );
  } finally {
    await page.close().catch(() => {});
  }
}

/* 탭 여럿을 골라 한 번에 닫기 (2026-12-25, the person: 「지금 탭창에 닫기도 하나하나 닫아야해서 힘들어」). After a restart three
 * finished helpers stood on the strip and each took its own press on its own ×; 「나머지 탭 닫기」 was there, one dialog a seat.
 *
 *   ① ⌘ picks tabs without staging or waking one, and a pin is not picked;
 *   ② the × of a picked tab closes them all, with no question where nothing is at work;
 *   ③ ⇧ takes the run, and a seat and a conversation at work in it are named in ONE question — the running switch off, as
 *      theirs is; 「취소」 ends nothing and leaves the picks;
 *   ④ answered, all of them go, and no sleeping tab is woken on the way out;
 *   ⑤ a press elsewhere lets the picks go;
 *   ⑥ the menu of a picked tab speaks of them all, and stages nothing;
 *   ⑦ a crowded strip folds its quiet tabs to a mark with no ×: they are picked by the mark and closed by ⌘W;
 *   ⑧ 「취소」 on one file's unsaved words stops the run before any terminal has ended;
 *   ⑨ the new words read in four catalogs. */
export async function testCloseTogether({ browser, origin, ok, faults }) {
  const { page } = await openWindowTestPage(browser, origin, { faults });
  try {
    // Wide enough that no tab folds: a folded one has no ×. The crowded strip is ⑦'s.
    await page.setViewportSize({ width: 2400, height: 900 });
    await page.waitForFunction(() => projectsRead);
    const SEAT = { run: "run-9711", name: "ZO", generation: 1, term: 9711 };
    const { ids, mod } = await page.evaluate(async (seat) => {
      setLocale("ko", { persist: false });
      const settle = (ms = 60) => new Promise((done) => setTimeout(done, ms));
      const A = activeWorktreePath;
      window.__LINES__ = [];
      window.__ANSWER__.log_window_error = (args) => {
        window.__LINES__.push(String(args?.message ?? ""));
        return null;
      };
      window.__ENDED__ = [];
      window.__ANSWER__.close_term = (args) => {
        window.__ENDED__.push(args?.term);
        return null;
      };
      window.__WOKEN__ = [];
      window.wakeStoredTab = async (tab) => { window.__WOKEN__.push(tab.id); };
      setConfirmCloseRunning(false);
      const shell = (term, agent = null) => {
        mountTermTab(term, { worktree: A, ...(agent && { agent: "Claude" }) }, { placement: "tab", focus: false });
        if (agent) paneAgents.set(term, agent);
        return tabOfTerm(term);
      };
      const stored = (id) => openStoredTab({
        id, root: { type: "leaf" }, running: { 0: "claude" },
        agents: { 0: { agent: "claude", key: "session_id", id: `8f0c1d52-0b7a-4c43-9d3e-5a1f2b3c4d${id - 9700}` } },
      }, A, "restore");
      const coord = shell(seat.term, "claude");
      const busy = shell(9712, "claude");
      const idle = shell(9713, "claude");
      const plain = shell(9714);
      const asleep = stored(9715);
      const asleepToo = stored(9716);
      const pinned = shell(9717);
      pinTab(pinned);
      hookStates.set(9712, "working");
      hookStates.set(9713, "done");
      window.__ANSWER__.coordinator_seats = () => [{ ...seat, seat: true, held: true, vacated_ms: null }];
      for (let tries = 0; tries < 80 && coordinatorSeats.length === 0; tries += 1) {
        for (const listener of window.__LISTENERS__["ledger:changed"] ?? []) listener({ payload: Date.now() });
        await settle(25);
      }
      setActiveTab(coord.id);
      renderTabs();
      await window.__PAINTED__();
      window.__WOKEN__.length = 0;
      return {
        ids: { coord: coord.id, busy: busy.id, idle: idle.id, plain: plain.id, asleep: asleep.id, asleepToo: asleepToo.id, pinned: pinned.id },
        mod: usesCommandModifier ? "Meta" : "Control",
      };
    }, SEAT);
    const tab = (id) => `.tab[data-tab="${id}"]`;
    const read = () => page.evaluate(() => ({
      picked: [...document.querySelectorAll(".tab.is-picked")].map((node) => node.dataset.tab),
      selected: [...document.querySelectorAll(".tab-list .tab[aria-selected=true]")].map((node) => node.dataset.tab),
      open: tabs.map((one) => one.id),
      front: activeTabId,
      ended: [...window.__ENDED__].sort(),
      woken: [...window.__WOKEN__],
      asked: !document.getElementById("ask-scrim").hidden,
    }));
    const settled = () => page.waitForTimeout(150);

    /* ① */
    for (const id of [ids.pinned, ids.idle, ids.plain, ids.asleep]) await page.click(tab(id), { modifiers: [mod] });
    const picked = await read();
    const worn = await page.evaluate((id) => {
      const node = document.querySelector(`.tab[data-tab="${id}"]`);
      const close = node.querySelector(".tab-close");
      return { ring: getComputedStyle(node).boxShadow, name: close.getAttribute("aria-label"), want: t("tab.closePicked", "탭 {{n}}개 닫기", { n: 3 }) };
    }, ids.plain);
    ok(
      "⌘ on three tabs picks them where they stand — ringed, said to a screen reader, a pin left out — while the tab in front stays and no sleeping one wakes",
      JSON.stringify(picked.picked) === JSON.stringify([ids.idle, ids.plain, ids.asleep]) &&
        picked.picked.every((id) => picked.selected.includes(id)) && picked.front === ids.coord && picked.woken.length === 0 &&
        worn.ring.includes("inset") && worn.name === worn.want,
      JSON.stringify({ picked, worn, ids }),
    );

    /* ② */
    await page.click(`${tab(ids.plain)} .tab-close`);
    await settled();
    const together = await read();
    ok(
      "the × of one picked tab closes all three with no question, nothing being at work in them, and the tab in front stays",
      ![ids.idle, ids.plain, ids.asleep].some((id) => together.open.includes(id)) &&
        [ids.coord, ids.busy, ids.asleepToo, ids.pinned].every((id) => together.open.includes(id)) &&
        JSON.stringify(together.ended) === "[9713,9714]" && !together.asked && together.front === ids.coord && together.woken.length === 0,
      JSON.stringify(together),
    );

    /* ③ */
    await page.click(tab(ids.asleepToo), { modifiers: ["Shift"] });
    const range = await read();
    const from = await page.evaluate(() => window.__LINES__.length);
    await page.click(`${tab(ids.busy)} .tab-close`);
    await settled();
    const question = await page.evaluate(({ busy, seat }) => ({
      asked: !document.getElementById("ask-scrim").hidden,
      title: document.getElementById("ask-title").textContent,
      body: document.getElementById("ask-body").textContent,
      yes: document.getElementById("ask-yes").textContent,
      behind: !document.getElementById("ask-more").hidden,
      wantTitle: t("tab.closePickedTitle", "탭 {{n}}개를 닫을까요?", { n: 3 }),
      wantYes: t("tab.closePicked", "탭 {{n}}개 닫기", { n: 3 }),
      seat: t("terminal.holdsCoordinators", "코디 판 {{n}}개({{names}})", { n: 1, names: seat }),
      working: t("terminal.runWorking", "하던 일이 멈추는 대화: {{names}}", { names: tabLabel(tabs.find((one) => one.id === busy)) }),
      ended: window.__ENDED__.length,
    }), { busy: ids.busy, seat: SEAT.name });
    if (question.asked) await page.click("#ask-no");
    await settled();
    const kept = await read();
    const keptLines = await page.evaluate((at) => window.__LINES__.slice(at).filter((line) => line.startsWith("close tab ")), from);
    ok(
      "⇧ takes the run from the tab in front, and its close asks ONE question naming the seat and the conversation at work, though the running switch is off",
      JSON.stringify(range.picked) === JSON.stringify([ids.coord, ids.busy, ids.asleepToo]) &&
        question.asked && question.title === question.wantTitle && question.yes === question.wantYes && !question.behind &&
        question.body.includes(question.seat) && question.body.includes(question.working) && question.ended === 2,
      JSON.stringify({ range, question }),
    );
    ok(
      "「취소」 ends nothing, leaves the three picked, and the black box says each was kept",
      range.picked.every((id) => kept.open.includes(id)) && kept.ended.length === 2 && kept.woken.length === 0 &&
        JSON.stringify(kept.picked) === JSON.stringify(range.picked) &&
        keptLines.length === 3 && keptLines.every((line) => line.includes(" by button · person click") && line.endsWith("→ kept")),
      JSON.stringify({ kept, keptLines }),
    );

    /* ④ */
    await page.click(`${tab(ids.busy)} .tab-close`);
    await settled();
    if ((await read()).asked) await page.click("#ask-yes");
    await settled();
    const gone = await read();
    ok(
      "answered, all three go — the one in front too — and the sleeping tab among them is never woken on its way out",
      !range.picked.some((id) => gone.open.includes(id)) && gone.open.includes(ids.pinned) &&
        JSON.stringify(gone.ended) === "[9711,9712,9713,9714]" && gone.woken.length === 0 && gone.picked.length === 0 && !gone.asked,
      JSON.stringify(gone),
    );

    /* ⑤, ⑥ */
    const pair = await page.evaluate(async () => {
      const A = activeWorktreePath;
      for (const term of [9721, 9722]) mountTermTab(term, { worktree: A }, { placement: "tab", focus: false });
      renderTabs();
      await window.__PAINTED__();
      return [9721, 9722].map((term) => tabOfTerm(term).id);
    });
    for (const id of pair) await page.click(tab(id), { modifiers: [mod] });
    const pairPicked = (await read()).picked.length;
    await page.click("#sb-count");
    const elsewhere = (await read()).picked.length;
    ok("a press elsewhere lets the picks go", pairPicked === 2 && elsewhere === 0, JSON.stringify({ pairPicked, elsewhere }));
    for (const id of pair) await page.click(tab(id), { modifiers: [mod] });
    const frontBefore = (await read()).front;
    await page.click(tab(pair[0]), { button: "right" });
    const row = page.locator("#sidebar-menu .sidebar-menu-item", { hasText: await page.evaluate(() => t("tab.closePicked", "탭 {{n}}개 닫기", { n: 2 })) });
    const rows = await row.count();
    const frontUnder = (await read()).front;
    if (rows === 1) await row.click();
    await settled();
    const byMenu = await read();
    ok(
      "the menu of a picked tab offers to close them all, stages none of them, and does it",
      rows === 1 && frontUnder === frontBefore && !pair.some((id) => byMenu.open.includes(id)) && !byMenu.asked,
      JSON.stringify({ rows, frontBefore, frontUnder, byMenu }),
    );

    /* ⑦ */
    const crowd = await page.evaluate(async () => {
      // The boot these pages stand on takes ⌘W away; this page wants it as it ships.
      delete keybindingOverrides["tab.close"];
      rebuildBound();
      for (let term = 9741; term <= 9752; term += 1) mountTermTab(term, { worktree: activeWorktreePath }, { placement: "tab", focus: false });
      renderTabs();
      await window.__PAINTED__();
      return [9742, 9744, 9746].map((term) => tabOfTerm(term).id);
    });
    await page.setViewportSize({ width: 1100, height: 900 });
    await page.waitForFunction((ids) => ids.every((id) => document.querySelector(`.tab[data-tab="${id}"]`)?.hasAttribute("data-folded")), crowd);
    for (const id of crowd) await page.click(tab(id), { modifiers: [mod] });
    const crowded = await read();
    await page.keyboard.press(`${mod}+w`);
    await settled();
    const thinned = await read();
    ok(
      "in a crowded strip, where a folded tab has no ×, ⌘W closes the tabs picked by their marks and leaves the one in front",
      JSON.stringify(crowded.picked) === JSON.stringify(crowd) && !thinned.asked && thinned.front === crowded.front &&
        crowded.open.filter((id) => !thinned.open.includes(id)).join() === crowd.join() &&
        [9742, 9744, 9746].every((term) => thinned.ended.includes(term)),
      JSON.stringify({ crowd, crowded, thinned }),
    );
    await page.setViewportSize({ width: 2400, height: 900 });

    /* ⑧ */
    const unsaved = await page.evaluate(async () => {
      window.__ANSWER__.read_text_file = () => ({ text: "# kept", version: "1:1" });
      window.__ANSWER__.file_version = () => "1:1";
      mountTermTab(9731, { worktree: activeWorktreePath }, { placement: "tab", focus: false });
      await openFile("/tmp/close-together.md");
      const doc = tabs.find((one) => one.id === "file:/tmp/close-together.md");
      doc.draft = "# typed and not saved";
      renderTabs();
      await window.__PAINTED__();
      return { doc: doc.id, term: tabOfTerm(9731).id };
    });
    for (const id of [unsaved.term, unsaved.doc]) await page.click(tab(id), { modifiers: [mod] });
    await page.click(`${tab(unsaved.term)} .tab-close`);
    await settled();
    const saveAsked = await page.evaluate(() => !document.getElementById("save-scrim").hidden);
    if (saveAsked) await page.click("#save-cancel");
    await settled();
    const stopped = await read();
    await page.evaluate((id) => closeTab(id), unsaved.term);
    await settled();
    const later = await read();
    ok(
      "「취소」 on a file's unsaved words stops the run before its terminal has ended, and that terminal closes as usual afterwards",
      saveAsked && stopped.open.includes(unsaved.doc) && stopped.open.includes(unsaved.term) && !stopped.ended.includes(9731) &&
        !later.open.includes(unsaved.term) && later.ended.includes(9731),
      JSON.stringify({ saveAsked, stopped, later }),
    );

    /* ⑨ */
    const missing = await page.evaluate(() => ["en", "ja", "zh", "es"].flatMap((code) =>
      ["tab.closePicked", "tab.closePickedTitle", "tab.closeTip", "terminal.runHolds", "terminal.runWorking"]
        .filter((key) => typeof CATALOG[code]?.[key] !== "string").map((key) => `${code}:${key}`)));
    ok("the words of closing together read in four catalogs", missing.length === 0, JSON.stringify(missing));
  } finally {
    await page.close().catch(() => {});
  }
}

export async function testRestartNotice({ browser, origin, ok, faults }) {
  const { page } = await openWindowTestPage(browser, origin, { faults, before: recordBootPhases });
  try {
    await page.setViewportSize({ width: 1440, height: 900 });
    // The boot asks for the installed build's notice once its last awaited phase stands
    // (`askReleaseStatus` after `browser_tabs_restored`), and an answer with no notice closes
    // the update toast. Landing after this test raised its own toast, it closed it under the
    // click (CI 11-28: "not stable", then detached): the test starts once the boot has asked.
    await waitBootSettled(page);
    await page.evaluate(() => {
      setLocale("ko", { persist: false });
      window.__ROAD__ = [];
      const heard = (kind, answer = null) => (args) => {
        window.__ROAD__.push([kind, JSON.parse(JSON.stringify(args ?? {}))]);
        return typeof answer === "function" ? answer(args) : answer;
      };
      window.__ANSWER__.relaunch_window = heard("relaunch");
      window.__ANSWER__.leave_hold = heard("hold");
      window.__ANSWER__.leave_cancel = heard("cancel");
      let requestId = 0;
      window.__ANSWER__.leave_when_idle = heard("arm", (args) => ({ requestId: ++requestId, road: args.road, running: 1, unknown: 0, waitedMin: 0, waitMin: 30 }));
      window.__ANSWER__.leave_now = heard("now");
      window.__IDLE__ = { busy: false, workers: 0, turning: 0, background: 0, unknown: 0, running: 0, gap: true };
      window.__BUSY__ = { busy: true, workers: 2, turning: 1, background: 1, unknown: 0, running: 1, gap: false };
      window.__CENSUS__ = window.__IDLE__;
      window.__ANSWER__.busy_census = (args) => ({
        road: args.road, door: args.door ?? null, busy: window.__CENSUS__, waitMin: 30, answerSec: null,
      });
      // The lane installed 1.1.86 under the running 1.1.85: the build a restart brings.
      releaseNotice = {
        app: {
          change: "version", installed: "d5570f5f5aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", installed_version: "1.1.86",
          running: "9be7b2a47aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", running_version: "1.1.85",
        },
        zo: null,
      };
      noticedBuilds.clear();
      for (const note of document.querySelectorAll(".toast")) note.remove();
      raiseUpdateToast();
    });
    const notices = () => page.evaluate(() => [...document.querySelectorAll(".toast")]
      .filter((note) => note.dataset.notice === "exit-notice" && !note.classList.contains("is-closing"))
      .map((note) => note.querySelector(".toast-text")?.textContent ?? ""));
    const road = () => page.evaluate(() => window.__ROAD__.map(([kind, args]) => [kind, args]));
    // A press only on what stands: a window with no notice says so in a check, not a timeout.
    const press = async (selector) => {
      if ((await page.locator(selector).count()) === 0) return false;
      await page.click(selector);
      return true;
    };

    /* ① — a key, then the person's click on 「다시 시작」 with nothing busy. */
    await page.keyboard.press("ArrowDown");
    await press('.toast[data-notice="update"] .toast-action');
    await page.waitForTimeout(150);
    const pressed = { notices: await notices(), road: await road() };
    const went = pressed.road.find(([kind]) => kind === "now")?.[1] ?? null;
    ok(
      "a restart door with nothing busy goes at once by the way out, never the restart road itself, naming the hand that pressed it and standing no notice",
      went?.road === "restart" && went.door === "update-toast" && went.unasked === true && went.by === "person click" &&
        !pressed.road.some(([kind]) => kind === "relaunch" || kind === "hold") && pressed.notices.length === 0,
      JSON.stringify(pressed),
    );

    /* ② — a wait's gap: its notice, then the beat's next line, said in place; a key while it stands, said once a line. */
    const beat = async (seconds, held) => {
      await page.evaluate((line) => {
        for (const handler of window.__LISTENERS__["exit:notice"] ?? []) handler({ payload: line });
      }, { requestId: 1, road: "restart", door: "update-toast", seconds, held });
      await page.waitForTimeout(80);
    };
    await beat(10, false);
    const raised = {
      notices: await notices(),
      want: await page.evaluate(() => t("exit.noticeTo", "{{seconds}}초 뒤 {{version}}(으)로 다시 시작합니다", { seconds: 10, version: "1.1.86" })),
      holds: (await road()).filter(([kind]) => kind === "hold"),
    };
    ok(
      "a wait that found its gap stands 「10초 뒤 1.1.86(으)로 다시 시작합니다」 before it goes, and the person's last key is reported (t-67936)",
      raised.notices.length === 1 && raised.notices[0] === raised.want &&
        raised.holds.length === 1 && Number.isInteger(raised.holds[0][1].agoMs) && raised.holds[0][1].agoMs >= 0,
      JSON.stringify(raised),
    );
    const holdsBefore = raised.holds.length;
    await beat(4, true);
    const holdsAfterLine = (await road()).filter(([kind]) => kind === "hold").length;
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("ArrowDown");
    await page.waitForTimeout(80);
    const keyed = (await road()).filter(([kind]) => kind === "hold");
    const moved = {
      notices: await notices(),
      want: await page.evaluate(() => `${t("exit.noticeHeld", "입력 중이라 미룹니다")} · ${t("exit.noticeTo", "{{seconds}}초 뒤 {{version}}(으)로 다시 시작합니다", { seconds: 4, version: "1.1.86" })}`),
      lineReports: holdsAfterLine - holdsBefore,
      keyReports: keyed.length - holdsAfterLine,
      lastKey: keyed.at(-1)?.[1] ?? null,
    };
    ok(
      "the beat's next line is said in the same one line — 「입력 중이라 미룹니다 · 4초 뒤 …」 while the person's typing holds it — and two keys while it stands are said to the backend once",
      moved.notices.length === 1 && moved.notices[0] === moved.want &&
        moved.lineReports === 1 && moved.keyReports === 1 && moved.lastKey?.agoMs === 0,
      JSON.stringify(moved),
    );

    /* ③ — 「취소」. */
    await press('.toast[data-notice="exit-notice"] .toast-action');
    await page.waitForTimeout(300);
    const cancelled = { notices: await notices(), road: await road() };
    ok(
      "「취소」 takes the notice down and tells the backend",
      cancelled.notices.length === 0 && cancelled.road.some(([kind, args]) => kind === "cancel" && args.noticeId === 1),
      JSON.stringify(cancelled),
    );

    /* ④ — work in progress: the census's question, then 「지금 다시 시작」 — at once too. */
    await page.evaluate(() => {
      window.__CENSUS__ = window.__BUSY__;
      window.__ROAD__ = [];
      void askBeforeRestart("window-material");
    });
    await page.waitForTimeout(150);
    const questioned = await page.evaluate(() => !document.getElementById("ask-scrim").hidden);
    if (questioned) await press("#ask-no");
    await page.waitForTimeout(150);
    const now = { questioned, notices: await notices(), road: await road() };
    const nowWent = now.road.find(([kind]) => kind === "now")?.[1] ?? null;
    ok(
      "「지금 다시 시작」 after the census's question goes at once as well, naming the hand that answered — never the restart road itself",
      questioned && nowWent?.road === "restart" && nowWent.door === "window-material" && nowWent.unasked === undefined &&
        typeof nowWent.by === "string" && nowWent.by.startsWith("person ") &&
        !now.road.some(([kind]) => kind === "relaunch") && now.notices.length === 0,
      JSON.stringify(now),
    );
    await page.evaluate(() => {
      for (const note of document.querySelectorAll(".toast")) note.remove();
    });

    /* ④b — t-76434: no worker busy, four coordinators mid-turn (2026-10-26
     * 22:56, `choice unasked`). The door asks, and the question names them —
     * and a fifth this window has not heard from yet (t-76504). */
    await page.evaluate(() => {
      window.__CENSUS__ = { busy: true, workers: 1, turning: 0, background: 0, unknown: 0, conversations: 4, unheardConversations: 1, running: 0, gap: false };
      window.__ROAD__ = [];
      void askBeforeRestart("update-toast");
    });
    await page.waitForTimeout(150);
    const talking = await page.evaluate(() => ({
      questioned: !document.getElementById("ask-scrim").hidden,
      body: document.getElementById("ask-scrim").textContent ?? "",
      want: t("exit.busyConversations", "턴 중인 대화 {{n}}개", { n: 4 }),
      wantUnheard: t("exit.busyUnheardConversations", "상태를 모르는 대화 {{n}}개", { n: 1 }),
      road: window.__ROAD__.map(([kind]) => kind),
    }));
    if (talking.questioned) await press("#ask-cancel").catch(() => false);
    await page.evaluate(() => {
      document.getElementById("ask-scrim").hidden = true;
      for (const note of document.querySelectorAll(".toast")) note.remove();
    });
    ok(
      "a restart over conversations mid-turn and no busy worker asks first, and its question says 「턴 중인 대화 4개」 and 「상태를 모르는 대화 1개」 — it no longer goes unasked (t-76434, t-76504)",
      talking.questioned && talking.body.includes(talking.want) && talking.body.includes(talking.wantUnheard) && !talking.road.includes("now"),
      JSON.stringify(talking),
    );

    /* ⑤ — the window a restart started says which build it came back as, once. */
    const back = await page.evaluate(async () => {
      const said = () => [...document.querySelectorAll(".toast")]
        .filter((note) => note.dataset.notice === "restart-back")
        .map((note) => note.querySelector(".toast-text")?.textContent ?? note.textContent ?? "");
      const answers = [
        { door: "update-toast", fromVersion: "1.1.85", fromCommit: "9be7b2a47", version: "1.1.86", commit: "d5570f5f5" },
        { door: "update-toast", fromVersion: "1.1.86", fromCommit: "9be7b2a47", version: "1.1.86", commit: "d5570f5f5" },
        { door: "window-material", fromVersion: "1.1.86", fromCommit: "d5570f5f5", version: "1.1.86", commit: "d5570f5f5" },
        null,
      ];
      const seen = [];
      for (const answer of answers) {
        for (const note of document.querySelectorAll(".toast")) note.remove();
        window.__ANSWER__.boot_after_restart = () => answer;
        if (typeof sayRestartBack === "function") await sayRestartBack();
        seen.push(said());
      }
      return {
        seen,
        want: [
          [t("exit.backTo", "{{version}}(으)로 다시 시작했습니다 (업데이트)", { version: "1.1.86" })],
          [t("exit.backToBuild", "새 빌드({{sha}})로 다시 시작했습니다 (업데이트)", { sha: "d5570f5" })],
          [t("exit.back", "다시 시작했습니다")],
          [],
        ],
      };
    });
    ok(
      "the window a restart started says once which build it came back as — 「1.1.86(으)로 다시 시작했습니다 (업데이트)」, a new build by its sha, a plain restart plainly — and a start that was no restart says nothing",
      JSON.stringify(back.seen) === JSON.stringify(back.want),
      JSON.stringify(back),
    );

    /* ⑥ — the new words in every catalogue. */
    const langs = await page.evaluate(() => {
      const KEYS = ["exit.noticeTo", "exit.notice", "exit.noticeHeld", "exit.backTo", "exit.backToBuild", "exit.back", "exit.busyConversations", "exit.busyUnheardConversations"];
      const found = {};
      for (const code of ["en", "ja", "zh", "es"]) {
        found[code] = KEYS.filter((key) => typeof CATALOG[code]?.[key] !== "string");
      }
      return found;
    });
    const missing = Object.entries(langs).flatMap(([code, list]) => list.map((key) => `${code}:${key}`));
    ok(
      "every new restart word reads in English, Japanese, Chinese and Spanish, not in the Korean fallback",
      missing.length === 0,
      JSON.stringify({ missing }),
    );
  } finally {
    await page.close().catch(() => {});
  }
}
