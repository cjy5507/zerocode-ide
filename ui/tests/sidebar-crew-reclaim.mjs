import { openWindowTestPage } from "./window-boot.mjs";
import { ownedChildrenViolations } from "./sidebar-aria.mjs";

/* The familiar-frame sidebar's crew and reclaim words, read off the drawn rows (t-95957, draft v4).
 *
 * The check of 2026-11-05 (t-95926) found that nothing under ui/tests read `.wt-agent-reclaim`, `.is-crew` or a
 * worker's second line, so a ledger change that only set `release_held` left 「회수 중」 standing and no test saw it.
 * The scene is a synthetic ledger built from the window's own roads (`hook:agent`, `ledger:changed` over
 * `ledger_agents` and `coordinator_seats`, `project_catalog`), with the sidebar at the 313px the draft is drawn at:
 *   ① a coordinator's worker at a pane in another checkout stands once, its own row under the coordinator's (t-165510;
 *      it stood twice, that row in its own card and a line under the coordinator); a worker whose pane this window does
 *      not hold is a line under the coordinator's row — 「과업 이름 · 상태 · t-…」, the most pressing first, each press
 *      its own worker, a long name giving way before the state's word (t-139200; they were one counted line,
 *      「워커 N」) — and a worker's second line says its task and its coordinator;
 *   ② a refused reclaim the ledger reports by `release_held` alone turns 「회수 중」 into 보류 — on the 「완료 N개」 line
 *      and on the coordinator's crew line — and a worker at a pane elsewhere whose turn ended still stands once;
 *   ③ the 「완료 N개」 line breaks its finished panes down — 「회수 중 2 · 보류 1」 — and, opened, each row says its own
 *      reclaim word and the reason in its tip;
 *   ④ the 「완료 N개」 line is one button: its chevron is drawn for the eye only, and the row says it is expanded;
 *   ⑤ a 「완료 N개」 that folds only helpers (no pane ever stood) says nothing about a reclaim;
 *   ⑥ a resting row's model moves to its tooltip, so a coordinator's name reads at 313px;
 *   ⑦ the new words read in the four other catalogues;
 *   ⑧ a coordinator's row that folds child panes is one button too (r2): axe's nested-interactive finds nothing in the card
 *      list, the chevron is drawn for the eye, a press on it folds from the row's own press, and Left and Right are the
 *      keyboard's way to the same fold;
 *   ⑨ a helper's reading hand is a button beside its row, not one inside it (r3): axe finds nothing in the card list, at
 *      work or opened in the 「완료 N개」 line; the hand stays the next tab stop after its row, is silent at rest and shows
 *      at the row's right end when the row is pointed at, a press on it opens the helper's page once and goes to no pane,
 *      and the arrows step on from it;
 *   ⑩ (review F2) a worker at a pane in another checkout that still stands under its coordinator — its work waiting on
 *      the coordinator, or the person on its tab — says on its row what its crew line said of the window's reclaim:
 *      「회수 보류」 in the caution's ink with the reason, 「회수 중」 while the window closes the pane. Its checkout's
 *      branch line says where the work stands. A worker in the coordinator's own checkout keeps its own word;
 *   ⑪ (t-166146) a refused reclaim waits for the person's hand, as a question does: with the coordinator's row folded,
 *      the worker's row that says 「회수 보류」 still stands under it, and so does the 「완료 N개」 line that counts one,
 *      unopened, as 1.1.200's crew line stood. Released, each folds again; 「회수 중」 folds, the window ends it by itself.
 *      A press on the line opens it and the coordinator's fold with it. */

const RUN = { run: "run-crew", name: "크루 런", generation: 1 };
const LEAD = 9901;
const WORKER = 9902;
const FINISHED = [9903, 9904, 9905];
const RESTING = 9906;
const SOLO = 9907;
const SECOND = 9908;
/* A worker of the run whose pane this window does not hold — another window's. */
const ELSEWHERE = 9909;
const PATHS = ["/r/main", "/r/w-a", "/r/solo"];
const HELD_REASON = "입력칸에 사람 글자가 있어 판을 닫지 않음";

/* The scene, on a page that has booted: also what a capture of these rows stands on (t-95957). */
export async function standCrewReclaimScene(page) {
  await page.setViewportSize({ width: 1280, height: 1400 });
  await page.waitForFunction(() => projectsRead);
  await page.evaluate(async ({ run, lead, worker, elsewhere, finished, resting, solo, paths }) => {
    setLocale("ko", { persist: false });
    setEveryProjectClosed(false);
    setPanelWidth("sidebar", 313);
    const tell = (name, payload) => {
      for (const handler of window.__LISTENERS__[name] ?? []) handler({ payload });
    };
    window.__TELL__ = tell;
    const rowOf = (over) => ({
      run: run.run, worker: "", agent: "claude", state: "working", ledger: "active", hearing: "pending",
      hearing_at: 1, checkout: "", task: "", task_id: "", reported: false, failed: false, settled: false,
      session: null, at: 1, review: { verified: false, merged: false, deployed: false, written: false, author: null },
      review_since_ms: null, closed: null, asking: false, wall: null, model: null, effort: null, handed_in: null,
      kept: null, taken_over: false, ...over,
    });
    const seat = (term, path, { agent = "claude", state = "working", model = "claude-opus-5-5", parent } = {}) => {
      tabs.push({ kind: "term", worktree: path, id: `tab-${term}`, layout: { type: "leaf", term } });
      paneAgents.set(term, agent);
      if (parent !== undefined) paneParents.set(term, parent);
      tell("hook:agent", { term, state: "working", agent, session: `s-${term}`, model });
      if (state !== "working") tell("hook:agent", { term, state, agent, session: `s-${term}`, model });
    };
    window.__LEDGER__ = [
      rowOf({ term: worker, checkout: "/r/w-a", worker: "w-a", task: "워커 과업", task_id: "t-9902" }),
      // No pane of this window holds it: the coordinator's row says it on a line of its own (`coordinatorCrew`).
      rowOf({ term: elsewhere, checkout: "/r/w-c", worker: "w-c", task: "다른 창 과업", task_id: "t-9909" }),
      ...finished.map((term, at) => rowOf({
        term, checkout: "/r/main", worker: `w-f${at}`, task: `끝난 과업 ${at}`, task_id: `t-990${3 + at}`,
        state: "done", ledger: "reclaimable", reported: true, progress: { stage: "merged" },
        // Landed work: nothing is left for the coordinator, so the pane folds into 「완료 N개」.
        review: { verified: true, merged: true, deployed: false, written: true, author: "coordinator" },
      })),
    ];
    window.__SEATS__ = [{ run: run.run, name: run.name, seat: true, term: lead, held: true, generation: run.generation, vacated_ms: null }];
    window.__ANSWER__.coordinator_seats = () => window.__SEATS__;
    panePrompts.set(lead, "검증까지 끝나면 main commit push");
    seat(lead, "/r/main", { state: "done" });
    seat(worker, "/r/w-a");
    for (const term of finished) seat(term, "/r/main", { state: "done", parent: lead });
    seat(resting, "/r/main", { agent: "codex", state: "done", model: "gpt-6-astra" });
    panePrompts.set(resting, "쉬는 코덱스");
    // A pane whose only finished children were helpers inside it: no pane of theirs ever stood.
    seat(solo, "/r/solo", { state: "done" });
    paneSubagents.set(solo, [{ id: "h-done", name: "explore", state: "done" }]);
    window.__ANSWER__.project_catalog = () => [{
      name: "r", path: "/r",
      external: { visibility: "show", legacy: false, authoritative: true, shown: 0, hidden: [], prompt: false, inbox: [] },
      worktrees: paths.map((path, at) => ({
        path, branch: path.slice(3), is_main: path === "/r/main", active: path === "/r/main", is_folder: false,
        ownership: "zerocode-managed", external_hidden: false, last_activity_ms: at,
      })),
    }];
    window.__ANSWER__.set_sidebar_view = () => null;
    setSidebarView({ groupBy: "repo", layout: "branches" });
    await refreshWorktrees();
    window.__LEDGER_MOVED__ = async (want = () => true) => {
      for (const listener of window.__LISTENERS__["ledger:changed"] ?? []) listener({ payload: Date.now() });
      for (let tries = 0; tries < 80 && !want(); tries += 1) await new Promise((done) => setTimeout(done, 25));
      await window.__PAINTED__();
      await new Promise((done) => setTimeout(done, 150));
      await window.__PAINTED__();
    };
    window.__MOVE__ = async (term, over) => {
      window.__LEDGER__ = window.__LEDGER__.map((row) => row.term === term ? { ...row, ...over } : row);
      await window.__LEDGER_MOVED__(() => {
        const fact = paneLedger.get(term);
        return fact && Object.entries(over).every(([key, value]) => (fact[key] ?? "") === (value ?? ""));
      });
    };
    await window.__LEDGER_MOVED__(() => paneLedger.size >= 5 && document.querySelector(".wt-agent.is-crew") !== null);
    const card = (path) => document.querySelector(`.wt-agents[data-worktree-path="${CSS.escape(path)}"]`);
    window.__HISTORY__ = (path) => {
      const node = card(path)?.querySelector(".wt-agent.is-history");
      if (!node) return null;
      const fold = node.querySelector(":scope > .wt-agent-fold");
      return {
        name: node.querySelector(".wt-agent-name")?.textContent ?? "",
        parts: [...node.querySelectorAll(".wt-agent-reclaim")].map((one) => ({
          word: one.textContent, tone: [...one.classList].find((name) => name.startsWith("is-"))?.slice(3) ?? "",
        })),
        aria: node.getAttribute("aria-label") ?? "",
        tip: node.dataset.tip ?? "",
        expanded: node.getAttribute("aria-expanded"),
        inner: node.querySelectorAll('[role="button"], [tabindex]').length,
        foldHidden: fold?.getAttribute("aria-hidden") ?? null,
        foldExpanded: fold?.getAttribute("aria-expanded") ?? null,
      };
    };
    window.__CREW__ = (path) => {
      const node = card(path)?.querySelector(".wt-agent.is-crew");
      if (!node) return null;
      const mood = node.querySelector(".wt-agent-crew-mood");
      return {
        name: node.querySelector(".wt-agent-name")?.textContent ?? "",
        mood: mood?.textContent ?? "",
        tone: mood ? [...mood.classList].find((name) => name.startsWith("is-"))?.slice(3) ?? "" : "",
        tasks: node.querySelector(".wt-agent-crew-tasks")?.textContent ?? "",
        inner: node.querySelectorAll('[role="button"], [tabindex]').length,
      };
    };
    // Every worker's line under the coordinator, in the order they stand, with what a 313px column leaves of each.
    window.__CREWS__ = (path) => [...(card(path)?.querySelectorAll(".wt-agent.is-crew") ?? [])].map((node) => {
      const name = node.querySelector(".wt-agent-name");
      const edge = node.querySelector(".wt-agent-body").getBoundingClientRect().right + 0.5;
      const within = (selector) => {
        const part = node.querySelector(selector);
        return part ? part.getBoundingClientRect().right <= edge : false;
      };
      return {
        name: name?.textContent ?? "",
        clipped: name ? name.scrollWidth > name.clientWidth + 1 : false,
        mood: node.querySelector(".wt-agent-crew-mood")?.textContent ?? "",
        moodRead: within(".wt-agent-crew-mood"),
        tasks: node.querySelector(".wt-agent-crew-tasks")?.textContent ?? "",
        tasksRead: within(".wt-agent-crew-tasks"),
        depth: Number(node.dataset.depth ?? 0),
        aria: node.getAttribute("aria-label") ?? "",
        tip: node.dataset.tip ?? "",
        inner: node.querySelectorAll('[role="button"], [tabindex]').length,
      };
    });
    window.__ROW__ = (term) => {
      const node = document.querySelector(`.wt-agent[data-term="${term}"]:not(.is-history):not(.is-crew)`);
      if (!node) return null;
      const name = node.querySelector(".wt-agent-name");
      return {
        name: name?.textContent ?? "",
        nameWidth: name ? Math.round(name.getBoundingClientRect().width) : 0,
        clipped: name ? name.scrollWidth > name.clientWidth + 1 : false,
        model: node.querySelector(".wt-agent-model")?.textContent ?? null,
        status: node.querySelector(":scope > .wt-agent-state")?.textContent ?? "",
        statusInk: (() => {
          const state = node.querySelector(":scope > .wt-agent-state");
          return state ? getComputedStyle(state).color : "";
        })(),
        task: node.querySelector(".wt-agent-meta .wt-agent-task")?.textContent ?? "",
        lead: node.querySelector(".wt-agent-meta .wt-agent-lead")?.textContent ?? "",
        tip: node.dataset.tip ?? "",
        classes: node.className,
      };
    };
    window.__INKS__ = () => {
      const probe = document.createElement("span");
      document.body.appendChild(probe);
      probe.style.color = "var(--signal-wait-ink)";
      const wait = getComputedStyle(probe).color;
      probe.remove();
      return { wait };
    };
  }, { run: RUN, lead: LEAD, worker: WORKER, elsewhere: ELSEWHERE, finished: FINISHED, resting: RESTING, solo: SOLO, paths: PATHS });
}

export const CREW_SCENE = Object.freeze({
  lead: LEAD, worker: WORKER, elsewhere: ELSEWHERE, finished: FINISHED, resting: RESTING, solo: SOLO, heldReason: HELD_REASON,
});

/* The row of a pane that folds its children: not the 「완료 N개」 line nor the crew line under it, which carry the same term. */
const foldingRow = (path, term) =>
  `.wt-agents[data-worktree-path="${path}"] .wt-agent[data-term="${term}"]:not(.is-history):not(.is-crew)`;

/* What a folding row says about itself, read off the drawn node. */
const foldFacts = (page, path, term) => page.evaluate(({ path, term }) => {
  const node = document.querySelector(`.wt-agents[data-worktree-path="${path}"] .wt-agent[data-term="${term}"]:not(.is-history):not(.is-crew)`);
  if (!node) return null;
  const chevron = node.querySelector(":scope > .wt-agent-fold");
  // The rows the card drew: a worker at a pane elsewhere stands under its coordinator there (`sidebarAgentHomes`).
  const model = worktreeAgentRows(path, sidebarAgentHomesDrawn).find((row) => row.term === term && !row.sub && !row.history && !row.crew);
  return {
    tag: node.tagName,
    expanded: node.getAttribute("aria-expanded"),
    aria: node.getAttribute("aria-label") ?? "",
    summary: node.classList.contains("is-folded-summary"),
    folded: agentFolded.has(term),
    kids: model?.kids ?? 0,
    disclosure: model ? (model.kidsShown
      ? t("board.kidsHide", "자식 에이전트 {{count}}개 숨기기", { count: model.kids })
      : t("board.kidsShow", "자식 에이전트 {{count}}개 표시", { count: model.kids })) : "",
    chevronHidden: chevron?.getAttribute("aria-hidden") ?? null,
    chevronRole: chevron?.getAttribute("role") ?? null,
    chevronTab: chevron?.getAttribute("tabindex") ?? null,
    chevronExpanded: chevron?.getAttribute("aria-expanded") ?? null,
    chevronLabel: chevron?.getAttribute("aria-label") ?? null,
    inner: node.querySelectorAll('[role="button"], [tabindex]').length,
    focused: document.activeElement?.dataset?.term === String(term) && document.activeElement?.getAttribute("aria-expanded") !== null,
  };
}, { path, term });

/* What a helper's reading hand says about itself, read off the drawn nodes. The hand and its row are found either way the
 * hand may stand — inside the row's button, or beside it in the helper's line — so the same read judges both. */
const SOLO_CARD = '.wt-agents[data-worktree-path="/r/solo"]';
const RUNNING = "h-run";
const handFacts = (page, path, sub) => page.evaluate(({ path, sub }) => {
  const host = document.querySelector(`.wt-agents[data-worktree-path="${path}"]`);
  const row = host?.querySelector(`.wt-agent[data-sub="${sub}"]`) ?? null;
  const hand = row?.querySelector(".wt-agent-peek") ?? row?.parentElement?.querySelector(":scope > .wt-agent-peek") ?? null;
  if (!row || !hand) return null;
  const box = (node) => { const one = node.getBoundingClientRect(); return { left: one.left, right: one.right, top: one.top, bottom: one.bottom, width: one.width }; };
  const stops = [...host.querySelectorAll('button, [role="button"], [tabindex]:not([tabindex="-1"])')];
  const style = getComputedStyle(hand);
  return {
    tag: hand.tagName,
    role: hand.getAttribute("role"),
    label: hand.getAttribute("aria-label") ?? "",
    inRowButton: hand.parentElement?.closest('button, [role="button"]') !== null,
    nextStop: stops[stops.indexOf(row) + 1] === hand,
    opacity: style.opacity,
    events: style.pointerEvents,
    hand: box(hand),
    row: box(row),
    wash: getComputedStyle(row).backgroundColor,
  };
}, { path, sub });

export async function testSidebarCrewReclaim({ browser, origin, ok, faults }) {
  const { page } = await openWindowTestPage(browser, origin, { faults });
  try {
    await standCrewReclaimScene(page);

    const words = await page.evaluate(() => ({
      going: t("agent.reclaim.going", "회수 중"),
      held: t("agent.crew.held", "회수 보류"),
      lead: t("agent.crew.lead", "코디 {{name}}", { name: "검증까지 끝나면 main commit push" }),
      asking: t("agent.crew.asking", "답 기다림"),
      working: bucketWord("working"),
      idle: bucketWord("idle"),
      history3: t("board.historyShow", "완료 {{count}}개 펼치기", { count: 3 }),
      history1: t("board.historyShow", "완료 {{count}}개 펼치기", { count: 1 }),
    }));

    /* ① — the worker at a pane elsewhere, the crew line and the worker's second line. */
    const first = await page.evaluate(({ worker }) => {
      const own = (path) => [...(document.querySelector(`.wt-agents[data-worktree-path="${path}"]:not([hidden])`)
        ?.querySelectorAll(`.wt-agent[data-term="${worker}"]:not(.is-crew):not(.is-history):not([data-sub])`) ?? [])];
      return {
        crew: window.__CREW__("/r/main"),
        crewTerms: [...document.querySelectorAll(".wt-agent.is-crew")].map((node) => Number(node.dataset.crewTerm)),
        under: own("/r/main").map((node) => Number(node.dataset.depth ?? 0)),
        home: own("/r/w-a").length,
        worker: window.__ROW__(worker),
      };
    }, { worker: WORKER });
    ok(
      "a coordinator's worker at a pane in another checkout stands once — its own row under the coordinator's, one step in — and no line under the coordinator names it again (t-165510)",
      JSON.stringify(first.under) === "[1]" && first.home === 0 && !first.crewTerms.includes(WORKER),
      JSON.stringify(first),
    );
    ok(
      "a coordinator's worker whose pane this window does not hold has a line under its row — 「다른 창 과업 · 대기 중 · t-9909」, named by its task as a worker's row is — as one button with nothing pressable inside",
      JSON.stringify(first.crewTerms) === JSON.stringify([ELSEWHERE]) && first.crew?.name === "다른 창 과업" &&
        first.crew?.mood === words.idle && first.crew?.tone === "rest" && first.crew?.tasks === "t-9909" && first.crew?.inner === 0,
      JSON.stringify(first),
    );
    ok(
      "a worker at work says its task and its coordinator on its second line — 「t-9902 · 코디 …」 — and not its model",
      first.worker?.task === "t-9902" && first.worker?.lead === words.lead && first.worker?.model === null,
      JSON.stringify(first.worker),
    );

    /* ① — a second worker whose pane is not here: a line each, the one that asks first, each press its own worker. */
    const two = await page.evaluate(async ({ second }) => {
      const crewLines = () => document.querySelectorAll('.wt-agents[data-worktree-path="/r/main"] .wt-agent.is-crew');
      const long = "끝까지 다 들어가지 않을 만큼 아주 긴 이름을 받은 둘째 워커의 과업";
      window.__LEDGER__ = [...window.__LEDGER__, {
        ...window.__LEDGER__[0], term: second, checkout: "/r/solo", worker: "w-b", task: long, task_id: "t-9908", asking: true,
      }];
      await window.__LEDGER_MOVED__(() => paneLedger.has(second) && crewLines().length === 2);
      const lines = window.__CREWS__("/r/main");
      const went = [];
      const real = window.focusAgentPane;
      window.focusAgentPane = (...args) => { went.push(args[2]); return Promise.resolve(); };
      try {
        for (const node of crewLines()) node.click();
      } finally {
        window.focusAgentPane = real;
      }
      // Back to the one worker away from this window the checks below stand on.
      window.__LEDGER__ = window.__LEDGER__.filter((row) => row.term !== second);
      await window.__LEDGER_MOVED__(() => !paneLedger.has(second) && crewLines().length === 1);
      return { lines, went, long, left: window.__CREWS__("/r/main").map((line) => line.tasks) };
    }, { second: SECOND });
    ok(
      "two workers whose panes are not here are two lines under the coordinator, one step in — the one that asks first, then the other — each saying its own name, state and task, where one counted line 「워커 2」 named only the most pressing",
      two.lines.length === 2 && two.lines.every((line) => line.depth === 1 && line.inner === 0) &&
        two.lines[0].name === two.long && two.lines[0].mood === words.asking && two.lines[0].tasks === "t-9908" &&
        two.lines[1].name === "다른 창 과업" && two.lines[1].mood === words.idle && two.lines[1].tasks === "t-9909",
      JSON.stringify(two.lines),
    );
    ok(
      "a name longer than the 313px column gives way first: it is cut with its whole words in the tooltip and the button's name, and the state's word and the task are still read",
      two.lines[0].clipped && two.lines[0].moodRead && two.lines[0].tasksRead &&
        two.lines[0].tip.includes(two.long) && two.lines[0].aria.includes(two.long) && two.lines[0].aria.includes(words.asking) &&
        !two.lines[1].clipped && two.lines[1].moodRead && two.lines[1].tasksRead,
      JSON.stringify(two.lines),
    );
    ok(
      "a press on a worker's line goes to that worker — each line its own — and the line of a worker the ledger no longer holds is gone",
      JSON.stringify(two.went) === JSON.stringify([SECOND, ELSEWHERE]) && JSON.stringify(two.left) === JSON.stringify(["t-9909"]),
      JSON.stringify({ went: two.went, left: two.left }),
    );

    /* ② and ③ — a reason alone turns 회수 중 into 보류, and the line breaks the panes down. */
    const going = await page.evaluate(() => window.__HISTORY__("/r/main"));
    ok(
      "three finished panes the window is closing read 「완료 3개 · 회수 중」 — one word when every pane says the same",
      going?.parts.length === 1 && going.parts[0].word === words.going && going.parts[0].tone === "busy",
      JSON.stringify(going),
    );
    const heldOnly = await page.evaluate(async ({ term, reason }) => {
      await window.__MOVE__(term, { release_held: reason });
      return { line: window.__HISTORY__("/r/main"), fact: paneLedger.get(term)?.release_held ?? null };
    }, { term: FINISHED[1], reason: HELD_REASON });
    ok(
      "a refused reclaim the ledger reports by release_held alone (its state still reclaimable) is drawn: the 「완료 N개」 line says 보류 in the caution's tone",
      heldOnly.fact === HELD_REASON && heldOnly.line?.parts.some((part) => part.tone === "held") &&
        heldOnly.line.tip.includes(HELD_REASON),
      JSON.stringify(heldOnly),
    );
    const broken = await page.evaluate(async ({ term }) => {
      await window.__MOVE__(term, { ledger: "release_unknown" });
      return {
        line: window.__HISTORY__("/r/main"),
        expected: [
          t("agent.reclaim.goingCount", "회수 중 {{count}}", { count: 1 }),
          t("agent.reclaim.heldCount", "보류 {{count}}", { count: 2 }),
        ],
      };
    }, { term: FINISHED[2] });
    ok(
      "panes in two reclaim states break the line down as the draft draws it — 「완료 3개 · 회수 중 1 · 보류 2」 — the 보류 part alone in the caution's tone, and the button's name says it too",
      JSON.stringify(broken.line?.parts.map((part) => part.word)) === JSON.stringify(broken.expected) &&
        broken.line.parts[0].tone === "busy" && broken.line.parts[1].tone === "held" &&
        broken.line.aria.includes(broken.expected[0]) && broken.line.aria.includes(broken.expected[1]),
      JSON.stringify(broken),
    );

    /* ④ — one button. */
    ok(
      "the 「완료 N개」 line is one button: nothing inside it is pressable, its chevron is aria-hidden, and the row itself carries aria-expanded",
      broken.line?.inner === 0 && broken.line.foldHidden === "true" && broken.line.foldExpanded === null &&
        broken.line.expanded === "false",
      JSON.stringify(broken.line),
    );

    /* ③ — opened, each row says its own reclaim. */
    const opened = await page.evaluate(async ({ finished, reason }) => {
      document.querySelector('.wt-agents[data-worktree-path="/r/main"] .wt-agent.is-history')?.click();
      await window.__PAINTED__();
      const rows = finished.map((term) => window.__ROW__(term));
      return {
        line: window.__HISTORY__("/r/main"), rows,
        going: t("agent.reclaim.going", "회수 중"),
        heldRow: t("agent.reclaim.heldRow", "보류 · {{reason}}", { reason }),
        heldBare: t("agent.reclaim.heldBare", "보류"),
        inks: window.__INKS__(),
      };
    }, { finished: FINISHED, reason: HELD_REASON });
    ok(
      "opened, each finished pane says its own reclaim at the right — 회수 중, 「보류 · <the reason>」 in the caution's ink, and a bare 보류 where the window could not confirm — with the reason in its tip and the name still read beside it, and the line says it is expanded",
      opened.line?.expanded === "true" &&
        opened.rows[0]?.status === opened.going &&
        opened.rows[1]?.status === opened.heldRow && opened.rows[1].tip.includes(HELD_REASON) && opened.rows[1].nameWidth >= 40 &&
        opened.rows[1].statusInk === opened.inks.wait &&
        opened.rows[2]?.status === opened.heldBare && opened.rows[2].statusInk === opened.inks.wait,
      JSON.stringify(opened),
    );
    await page.evaluate(async () => {
      document.querySelector('.wt-agents[data-worktree-path="/r/main"] .wt-agent.is-history')?.click();
      await window.__PAINTED__();
    });

    /* ② on the crew line — the worker away from this window: its pane is being closed, then its reclaim is refused by a
     * reason alone. */
    const crew = await page.evaluate(async ({ elsewhere, reason }) => {
      const line = () => document.querySelector('.wt-agents[data-worktree-path="/r/main"] .wt-agent.is-crew');
      // The keyboard rests on the worker's line while its state moves twice.
      const stood = line();
      stood.focus();
      await window.__MOVE__(elsewhere, { ledger: "reclaimable", state: "done" });
      const ending = window.__CREW__("/r/main");
      await window.__MOVE__(elsewhere, { release_held: reason });
      const held = window.__CREW__("/r/main");
      const kept = { same: line() === stood, focused: document.activeElement === stood, lines: document.querySelectorAll(".wt-agent.is-crew").length };
      stood.blur();
      return { ending, held, kept };
    }, { elsewhere: ELSEWHERE, reason: HELD_REASON });
    ok(
      "the coordinator's crew line says 회수 중 while the worker's finished pane is being closed, and 회수 보류 once the ledger gives a reason alone",
      crew.ending?.mood === words.going && crew.ending?.tone === "busy" &&
        crew.held?.mood === words.held && crew.held?.tone === "held",
      JSON.stringify(crew),
    );
    ok(
      "a worker's line whose state moved is drawn again in the button that stands — the same node, the keyboard's focus still on it, and no second line beside it",
      crew.kept.same && crew.kept.focused && crew.kept.lines === 1,
      JSON.stringify(crew.kept),
    );
    // And the worker at a pane elsewhere, its turn ended and the window closing its pane while its work waits on the
    // coordinator: still its one row under the coordinator, with no line beside it (t-165510).
    const ended = await page.evaluate(async ({ worker }) => {
      window.__TELL__("hook:agent", { term: worker, state: "done", agent: "claude", session: `s-${worker}`, model: "claude-opus-5-5" });
      await window.__MOVE__(worker, { ledger: "reclaimable", state: "done" });
      return [...document.querySelectorAll(".wt-agents:not([hidden]) .wt-agent:not(.is-history):not([data-sub])")]
        .filter((node) => (node.classList.contains("is-crew") ? node.dataset.crewTerm : node.dataset.term) === String(worker))
        .map((node) => ({ card: node.closest(".wt-agents")?.dataset.worktreePath ?? "", crew: node.classList.contains("is-crew"),
          depth: Number(node.dataset.depth ?? 0) }));
    }, { worker: WORKER });
    ok(
      "a worker at a pane elsewhere whose turn ended, its work waiting on the coordinator, still stands once — its own row under the coordinator, no line beside it",
      ended.length === 1 && ended[0].card === "/r/main" && !ended[0].crew && ended[0].depth === 1,
      JSON.stringify(ended),
    );

    /* The collapsed rail draws faces and dots: a worker's line has neither, so it is not drawn there, and the arrows
     * walk past it (the read of 5dd2733f3 — hidden, it stopped them). */
    const railed = await page.evaluate(({ lead }) => {
      const threads = document.querySelector(".threads");
      const host = document.querySelector('.wt-agents[data-worktree-path="/r/main"]');
      const line = host.querySelector(".wt-agent.is-crew");
      const leadRow = host.querySelector(`.wt-agent[data-term="${lead}"]:not(.is-history):not(.is-crew)`);
      threads.classList.add("is-railed");
      try {
        const display = getComputedStyle(line).display;
        leadRow.focus();
        leadRow.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true, cancelable: true }));
        const landed = document.activeElement;
        return {
          display, moved: landed !== leadRow, onLine: landed === line,
          landedDrawn: landed.getClientRects().length > 0, landed: landed.className,
        };
      } finally {
        threads.classList.remove("is-railed");
        document.activeElement?.blur?.();
      }
    }, { lead: LEAD });
    ok(
      "the collapsed rail draws no worker line, and Down from the coordinator's row lands on the next row the rail draws — not on the hidden line, and not nowhere",
      railed.display === "none" && railed.moved && !railed.onLine && railed.landedDrawn,
      JSON.stringify(railed),
    );

    /* ⑤ — helpers only. */
    const solo = await page.evaluate(() => window.__HISTORY__("/r/solo"));
    ok(
      "a 「완료 N개」 that folds only finished helpers says no reclaim word — no pane ever stood to close",
      solo !== null && solo.name.includes("1") && solo.parts.length === 0 && !solo.aria.includes("회수") && !solo.tip.includes("회수"),
      JSON.stringify(solo),
    );

    /* ⑥ — a resting row's name reads at 313px. */
    const rest = await page.evaluate(({ lead, resting }) => ({
      lead: window.__ROW__(lead), resting: window.__ROW__(resting),
      width: getComputedStyle(document.documentElement).getPropertyValue("--sidebar-width").trim(),
    }), { lead: LEAD, resting: RESTING });
    ok(
      "a resting row wears no model chip — the model rides its tooltip — so at a 313px sidebar a coordinator's name is read, not cut to one letter",
      rest.width === "313px" &&
        rest.lead?.model === null && rest.lead.tip.includes("claude-opus-5-5") && rest.lead.nameWidth >= 120 &&
        rest.resting?.model === null && rest.resting.tip.includes("gpt-6-astra") && !rest.resting.clipped && !rest.lead.clipped,
      JSON.stringify(rest),
    );

    /* ⑦ — the words in every catalogue. */
    const missing = await page.evaluate(() => {
      const keys = ["agent.reclaim.goingCount", "agent.reclaim.heldCount", "agent.reclaim.doneCount", "agent.reclaim.openCount",
        "agent.reclaim.heldRow", "agent.reclaim.heldBare"];
      return ["en", "ja", "zh", "es"].flatMap((code) => keys.filter((key) => !CATALOG[code]?.[key]).map((key) => `${code}:${key}`));
    });
    ok("the reclaim breakdown's words read in English, Japanese, Chinese and Spanish", missing.length === 0, JSON.stringify(missing));

    /* ⑧ — a coordinator's row that folds child panes is one button too (r2). The scene has two such rows: the
     * coordinator's own (it holds three finished panes and a worker) and a pane with one finished helper. */
    const nested = await ownedChildrenViolations(page, ".wt-agents", ["nested-interactive"]);
    ok(
      "no row of the card list nests a pressable in its button — axe's nested-interactive finds nothing, the rows that fold child panes included",
      nested.length === 0,
      JSON.stringify(nested),
    );
    const standing = { lead: await foldFacts(page, "/r/main", LEAD), solo: await foldFacts(page, "/r/solo", SOLO) };
    ok(
      "a row that folds child panes is one button: its chevron is aria-hidden with no role, tab stop or label of its own, nothing pressable stands inside the row, and the row carries aria-expanded and the chevron's words in its name",
      Object.values(standing).every((one) => one !== null && one.tag === "BUTTON" && one.kids > 0 && one.expanded === "true" &&
        one.chevronHidden === "true" && one.chevronRole === null && one.chevronTab === null && one.chevronExpanded === null &&
        one.chevronLabel === null && one.inner === 0 && one.aria.endsWith(one.disclosure)),
      JSON.stringify(standing),
    );
    // The press goes where the stage would take it: stood in for, so only the call is read.
    await page.evaluate(() => {
      window.__WENT__ = [];
      window.__REAL_FOCUS__ = focusAgentPane;
      window.focusAgentPane = (...args) => { window.__WENT__.push(args[2]); return Promise.resolve(); };
    });
    const chevron = `${foldingRow("/r/main", LEAD)} > .wt-agent-fold`;
    await page.locator(chevron).click();
    const shut = {
      facts: await foldFacts(page, "/r/main", LEAD),
      went: await page.evaluate(() => [...window.__WENT__]),
      nested: await ownedChildrenViolations(page, ".wt-agents", ["nested-interactive"]),
    };
    ok(
      "a press on the chevron folds the lineage from the row's own press — the row shuts and stands as the folded summary, goes to no pane, and the folded summary nests nothing either",
      shut.facts?.folded === true && shut.facts.expanded === "false" && shut.facts.summary && shut.facts.chevronHidden === "true" &&
        shut.facts.inner === 0 && shut.facts.aria.endsWith(shut.facts.disclosure) && shut.went.length === 0 && shut.nested.length === 0,
      JSON.stringify(shut),
    );
    await page.locator(chevron).click();
    await page.locator(`${foldingRow("/r/main", LEAD)} .wt-agent-name`).click();
    const pressed = { facts: await foldFacts(page, "/r/main", LEAD), went: await page.evaluate(() => [...window.__WENT__]) };
    ok(
      "a press on the row anywhere but the chevron goes to its pane and folds nothing",
      pressed.facts?.folded === false && pressed.facts.expanded === "true" && pressed.went.length === 1 && pressed.went[0] === LEAD,
      JSON.stringify(pressed),
    );
    await page.evaluate(() => { window.focusAgentPane = window.__REAL_FOCUS__; });
    // The chevron takes no tab stop, so the tree's keys are the keyboard's way to the same fold.
    await page.focus(foldingRow("/r/main", LEAD));
    await page.keyboard.press("ArrowLeft");
    const left = await foldFacts(page, "/r/main", LEAD);
    await page.keyboard.press("ArrowLeft");
    const leftAgain = await foldFacts(page, "/r/main", LEAD);
    await page.keyboard.press("ArrowRight");
    const right = await foldFacts(page, "/r/main", LEAD);
    ok(
      "Left shuts and Right opens a row that folds child panes — a key that does nothing on a row already so — and the focus stays on the row after the card is drawn again",
      left?.folded === true && left.expanded === "false" && left.focused &&
        leftAgain?.folded === true && leftAgain.focused &&
        right?.folded === false && right.expanded === "true" && right.focused,
      JSON.stringify({ left, leftAgain, right }),
    );

    /* ⑨ — a helper at work wears a reading hand, and the hand is a button beside the row, not one inside it (r3). The
     * scene's pane SOLO holds one finished helper; a second one, at work, stands under it. */
    const peekWord = await page.evaluate(() => t("session.subagentOpenTranscript", "헬퍼 대화 보기"));
    await page.evaluate(async ({ term }) => {
      window.__TELL__("hook:subagent", { term, rows: [
        { id: "h-done", name: "explore", state: "done" },
        { id: "h-run", name: "price-research", state: "running", tool_calls: 4 },
      ] });
      await window.__PAINTED__();
    }, { term: SOLO });
    const helperRow = `${SOLO_CARD} .wt-agent[data-sub="${RUNNING}"]`;
    const working = await ownedChildrenViolations(page, ".wt-agents", ["nested-interactive"]);
    const atWork = await handFacts(page, "/r/solo", RUNNING);
    ok(
      "a helper at work wears its reading hand as a button beside its row: axe's nested-interactive finds nothing in the card list, the hand is no button inside a button, it is the next tab stop after its row, and it carries the helper's page words",
      working.length === 0 && atWork !== null && atWork.tag === "BUTTON" && atWork.role === null && !atWork.inRowButton &&
        atWork.nextStop && atWork.label === peekWord,
      JSON.stringify({ working, atWork }),
    );
    await page.hover(helperRow);
    await page.waitForTimeout(300);
    const shown = await handFacts(page, "/r/solo", RUNNING);
    await page.hover(`${SOLO_CARD} .wt-agent-peek`);
    const onHand = await handFacts(page, "/r/solo", RUNNING);
    ok(
      "the hand is silent at rest — no ink, no width, no touch — and shows at the row's right end, inside the row, when the row is pointed at; the row keeps its wash while the pointer is on the hand",
      atWork?.opacity === "0" && atWork.events === "none" && atWork.hand.width === 0 &&
        shown?.opacity === "1" && shown.events === "auto" && Math.round(shown.hand.width) === 16 &&
        Math.abs(shown.row.right - shown.hand.right - 4) <= 1 && shown.hand.top >= shown.row.top && shown.hand.bottom <= shown.row.bottom &&
        shown.wash !== atWork.wash && onHand?.wash === shown.wash,
      JSON.stringify({ atWork, shown, onHand }),
    );
    // Where a press goes: the call is read, the stage is not moved. The row opens the helper's page too (it has no pane of
    // its own), so a press on the hand that also reached the row would be two calls.
    await page.evaluate(() => {
      window.__OPENED__ = [];
      window.__WENT__ = [];
      window.__REAL_OPEN__ = openHelperPage;
      window.__REAL_FOCUS__ = focusAgentPane;
      window.openHelperPage = (row, sub) => { window.__OPENED__.push(sub.id); return Promise.resolve(); };
      window.focusAgentPane = (...args) => { window.__WENT__.push(args[2]); return Promise.resolve(); };
    });
    const said = () => page.evaluate(() => ({ opened: [...window.__OPENED__], went: [...window.__WENT__] }));
    await page.locator(`${SOLO_CARD} .wt-agent-peek`).click();
    const byHand = await said();
    await page.focus(helperRow);
    await page.keyboard.press("Tab");
    const tabbed = await page.evaluate(() => document.activeElement?.classList.contains("wt-agent-peek") ?? false);
    await page.keyboard.press("Enter");
    const byKey = await said();
    await page.keyboard.press("ArrowUp");
    const stepped = await page.evaluate(() => ({
      row: document.activeElement?.classList.contains("wt-agent") ?? false, term: document.activeElement?.dataset?.term ?? null,
    }));
    await page.evaluate(() => { window.openHelperPage = window.__REAL_OPEN__; window.focusAgentPane = window.__REAL_FOCUS__; });
    ok(
      "a press on the hand opens the helper's page once and goes to no pane; Tab from the row reaches the hand, Enter on it opens the page again, and the arrow keys step on to the row above",
      byHand.opened.length === 1 && byHand.opened[0] === RUNNING && byHand.went.length === 0 &&
        tabbed && byKey.opened.length === 2 && byKey.went.length === 0 && stepped.row && stepped.term === String(SOLO),
      JSON.stringify({ byHand, tabbed, byKey, stepped }),
    );
    // The finished helper in the opened 「완료 N개」 line wears the same hand.
    await page.evaluate(async () => {
      document.querySelector('.wt-agents[data-worktree-path="/r/solo"] .wt-agent.is-history')?.click();
      await window.__PAINTED__();
    });
    const openedLine = await ownedChildrenViolations(page, ".wt-agents", ["nested-interactive"]);
    const hands = await page.evaluate(() => [...document.querySelectorAll('.wt-agents[data-worktree-path="/r/solo"] .wt-agent-peek')]
      .map((hand) => ({ tag: hand.tagName, inRowButton: hand.parentElement?.closest('button, [role="button"]') !== null })));
    ok(
      "opened, the 「완료 N개」 line stands its finished helper with the same hand, and the card list still nests nothing",
      openedLine.length === 0 && hands.length === 2 && hands.every((hand) => hand.tag === "BUTTON" && !hand.inRowButton),
      JSON.stringify({ openedLine, hands }),
    );
  } finally {
    await page.close();
  }

  /* ⑩ (review F2) a worker at a pane in another checkout that still stands under its coordinator — its work waiting on
   * the coordinator, or the person on its tab — says what its crew line said of the window's reclaim. */
  {
    const { page: scene } = await openWindowTestPage(browser, origin, { faults });
    try {
      await standCrewReclaimScene(scene);
      // The ledger moves one worker's row on; the window hears it as it does.
      await scene.evaluate(() => {
        window.__SAYS__ = async (term, over) => {
          window.__LEDGER__ = window.__LEDGER__.map((row) => (row.term === term ? { ...row, ...over } : row));
          await window.__LEDGER_MOVED__(() => {
            const fact = paneLedger.get(term);
            return fact !== undefined && ["ledger", "reported", "release_held", "progress"].every((key) =>
              !(key in over) || JSON.stringify(fact[key] ?? "") === JSON.stringify(over[key] ?? ""));
          });
        };
        // The worker's row under the coordinator, and what its own checkout's branch line says of the work's stage — null
        // while that checkout's card is off the list, the worker standing here (t-193299): the row's tip says it then.
        window.__STANDS__ = (term, own) => {
          const node = document.querySelector(
            `.wt-agents[data-worktree-path="/r/main"] .wt-agent[data-term="${term}"]:not(.is-crew):not(.is-history):not([data-sub])`,
          );
          const card = document.querySelector(`.wt-row[data-worktree-path="${own}"]`);
          const stage = card?.querySelector(".wt-stage");
          return {
            ...window.__ROW__(term),
            shown: node !== null && node.getClientRects().length > 0,
            label: node?.getAttribute("aria-label") ?? "",
            stage: card ? (stage && !stage.hidden ? stage.textContent : "") : null,
          };
        };
      });
      const words = await scene.evaluate(() => ({
        going: t("agent.reclaim.going", "회수 중"),
        goingTip: t("agent.reclaim.goingTip", "창이 곧 이 판을 닫고 남은 프로세스를 끝냅니다"),
        held: t("agent.crew.held", "회수 보류"),
        review: t("board.awaitingReview", "검증 대기"),
        handedIn: t("worktree.stage.handedIn", "넘김 끝 · 검토 대기"),
        landed: t("worktree.stage.landed", "착지됨"),
        inks: window.__INKS__(),
      }));
      // ㉠ it handed in, nobody verified it yet, and the window could not close its pane: words left in its line.
      const held = await scene.evaluate(async ({ worker, reason }) => {
        window.__TELL__("hook:agent", { term: worker, state: "done", agent: "claude", session: `s-${worker}`, model: "claude-opus-5-5" });
        await window.__SAYS__(worker, { state: "done", ledger: "reclaimable", reported: true, progress: { stage: "report_only" },
          release_held: reason });
        return window.__STANDS__(worker, "/r/w-a");
      }, { worker: WORKER, reason: HELD_REASON });
      ok(
        "㉠ a worker in a checkout of its own whose work waits on the coordinator, its pane held open by words in its line, says 「회수 보류」 on its row in the caution's ink, the reason in its tip and its name — and, its checkout's card off the list, its tip says it waits for review",
        held.shown && held.status === words.held && held.statusInk === words.inks.wait && held.classes.includes("is-reclaim-held")
          && held.tip.includes(HELD_REASON) && held.label.includes(words.held) && held.label.includes(HELD_REASON)
          && held.classes.includes("is-review") && held.stage === null && held.tip.includes(words.handedIn),
        JSON.stringify(held),
      );
      // The person clears the line: the window closes the pane.
      const going = await scene.evaluate(async ({ worker }) => {
        await window.__SAYS__(worker, { release_held: "" });
        return window.__STANDS__(worker, "/r/w-a");
      }, { worker: WORKER });
      ok(
        "and once nothing holds the pane, the row says 「회수 중」 — what the window is about to do in its tip — while its tip still says it waits for review",
        going.shown && going.status === words.going && going.classes.includes("is-reclaim-busy") && going.tip.includes(words.goingTip)
          && going.label.includes(words.going) && going.stage === null && going.tip.includes(words.handedIn),
        JSON.stringify(going),
      );
      // ㉡ its work is merged, and the person stands on its tab.
      const here = await scene.evaluate(async ({ worker, reason }) => {
        await window.__SAYS__(worker, {
          progress: { stage: "merged" }, review: { verified: true, merged: true, deployed: false, written: true, author: "coordinator" },
        });
        setActiveTab(`tab-${worker}`);
        await window.__PAINTED__();
        await new Promise((done) => setTimeout(done, 150));
        await window.__PAINTED__();
        const closing = window.__STANDS__(worker, "/r/w-a");
        await window.__SAYS__(worker, { release_held: reason });
        return { closing, kept: window.__STANDS__(worker, "/r/w-a") };
      }, { worker: WORKER, reason: HELD_REASON });
      ok(
        "㉡ merged, the person on its tab: the row still stands and says 「회수 중」, then 「회수 보류」 in the caution's ink once its line holds words — and its tip says 「착지됨」",
        here.closing.shown && here.closing.classes.includes("is-here") && here.closing.status === words.going
          && here.closing.stage === null && here.closing.tip.includes(words.landed)
          && here.kept.shown && here.kept.status === words.held && here.kept.statusInk === words.inks.wait && here.kept.tip.includes(HELD_REASON)
          && here.kept.stage === null && here.kept.tip.includes(words.landed),
        JSON.stringify(here),
      );
      // A worker in the coordinator's own checkout says where its work stands on its own row, as in 1.1.200: no other
      // line says it for that worker.
      const home = await scene.evaluate(async ({ term }) => {
        await window.__SAYS__(term, { progress: { stage: "report_only" },
          review: { verified: false, merged: false, deployed: false, written: false, author: null } });
        return window.__STANDS__(term, "/r/main");
      }, { term: FINISHED[0] });
      ok(
        "a worker in the coordinator's own checkout, its work waiting on the coordinator and its pane being closed, keeps its own word 「검증 대기」, as in 1.1.200",
        home.shown && home.status === words.review && !home.classes.includes("is-reclaim-"),
        JSON.stringify(home),
      );

      /* ⑪ the coordinator's row folded, on the same scene: the person off the worker's tab. */
      const folded = await scene.evaluate(async ({ lead, worker, reason }) => {
        setActiveTab(`tab-${lead}`);
        if (!agentFolded.has(lead)) flipAgentFold(lead);
        await window.__PAINTED__();
        // ㉠ its work waits on the coordinator, its pane held open by words in its line.
        await window.__SAYS__(worker, { progress: { stage: "report_only" }, release_held: reason,
          review: { verified: false, merged: false, deployed: false, written: false, author: null } });
        const waiting = { ...window.__STANDS__(worker, "/r/w-a"), folded: agentFolded.has(lead) };
        await window.__SAYS__(worker, { release_held: "" });
        const waitingGone = window.__STANDS__(worker, "/r/w-a");
        // ㉡ its work landed, so its pane is counted in the 「완료 N개」 line — and held open again.
        await window.__SAYS__(worker, { progress: { stage: "merged" }, release_held: reason,
          review: { verified: true, merged: true, deployed: false, written: true, author: "coordinator" } });
        const line = window.__HISTORY__("/r/main");
        const row = window.__STANDS__(worker, "/r/w-a");
        await window.__SAYS__(worker, { release_held: "" });
        const lineGone = window.__HISTORY__("/r/main");
        await window.__SAYS__(worker, { release_held: reason });
        // A press on that line opens it, and with it the coordinator's fold: what it counts stands under it.
        document.querySelector('.wt-agents[data-worktree-path="/r/main"] .wt-agent.is-history')?.click();
        await window.__PAINTED__();
        const opened = {
          folded: agentFolded.has(lead),
          line: window.__HISTORY__("/r/main"),
          row: [...document.querySelectorAll(`.wt-agents[data-worktree-path="/r/main"] .wt-agent[data-term="${worker}"]:not(.is-crew)`)]
            .filter((node) => !node.classList.contains("is-history") && node.getClientRects().length > 0)
            .map((node) => node.querySelector(":scope > .wt-agent-state")?.textContent ?? ""),
        };
        return { waiting, waitingGone, line, row, lineGone, opened };
      }, { lead: LEAD, worker: WORKER, reason: HELD_REASON });
      ok(
        "⑪㉠ with the coordinator's row folded, a worker whose work waits on it and whose pane the window cannot close still stands under it, 「회수 보류」 in the caution's ink with the reason — and folds away once nothing holds the pane (「회수 중」 folds, the window ends it by itself)",
        folded.waiting.folded && folded.waiting.shown && folded.waiting.status === words.held && folded.waiting.statusInk === words.inks.wait
          && folded.waiting.tip.includes(HELD_REASON) && !folded.waiting.classes.includes("is-ancestry")
          && !folded.waitingGone.shown,
        JSON.stringify({ waiting: folded.waiting, waitingGone: folded.waitingGone }),
      );
      ok(
        "⑪㉡ with the coordinator's row folded, the 「완료 N개」 line that counts a pane held open stands under it unopened, its 보류 in the caution's tone — the worker's own row stays folded in it, and the line folds away once nothing holds the pane",
        folded.line !== null && folded.line.expanded === "false" && folded.line.parts.some((part) => part.tone === "held")
          && folded.line.tip.includes(HELD_REASON) && !folded.row.shown && folded.lineGone === null,
        JSON.stringify({ line: folded.line, row: folded.row.shown, lineGone: folded.lineGone }),
      );
      ok(
        "⑪ a press on that line opens it and the coordinator's fold with it: the worker's row stands in it and says 보류",
        !folded.opened.folded && folded.opened.line?.expanded === "true" && folded.opened.row.length === 1
          && folded.opened.row[0].includes(HELD_REASON),
        JSON.stringify(folded.opened),
      );
    } finally {
      await scene.close();
    }
  }

  /* ⑫ (run-193020) 「회수 중」 is said only of a pane the window's sweep closes (`release_finished_panes`): a reclaimable
   * pane the person did not take over, of a run whose coordinator sits in this window. A pane taken over hours earlier
   * read 「완료 3개 · 회수 중」 while the sweep passed it by and wrote no reason. And a finished worktree's work whose
   * conversation this window does not know is still a door: its row opens what the work handed in, as the same work's
   * row under its coordinator does (`openSettledWork`) — it was a row no press reached. */
  {
    const { page: scene } = await openWindowTestPage(browser, origin, { faults });
    try {
      await standCrewReclaimScene(scene);
      const words = await scene.evaluate(() => ({
        going: t("agent.reclaim.going", "회수 중"),
        mixed: [t("agent.reclaim.goingCount", "회수 중 {{count}}", { count: 2 }), t("agent.reclaim.openCount", "열림 {{count}}", { count: 1 })],
        open3: t("agent.reclaim.open", "판 {{count}}개 열림", { count: 3 }),
      }));
      const taken = await scene.evaluate(async ({ term }) => {
        window.__LEDGER__ = window.__LEDGER__.map((row) => (row.term === term ? { ...row, taken_over: true } : row));
        await window.__LEDGER_MOVED__(() => paneLedger.get(term)?.takenOver === true);
        const line = window.__HISTORY__("/r/main");
        document.querySelector('.wt-agents[data-worktree-path="/r/main"] .wt-agent.is-history')?.click();
        await window.__PAINTED__();
        const row = window.__ROW__(term);
        document.querySelector('.wt-agents[data-worktree-path="/r/main"] .wt-agent.is-history')?.click();
        await window.__PAINTED__();
        return { line, row };
      }, { term: FINISHED[0] });
      ok(
        "⑫ a finished pane the person took over is one the window does not close: the 「완료 N개」 line says 「회수 중 2 · 열림 1」, not 회수 중 for all three, and opened, its row says no 회수 중",
        JSON.stringify(taken.line?.parts.map((part) => part.word)) === JSON.stringify(words.mixed) &&
          taken.line.parts[1].tone === "open" && taken.row !== null && taken.row.status !== words.going,
        JSON.stringify(taken),
      );
      const seatless = await scene.evaluate(async () => {
        // The run's coordinator sits in no pane of this window: the sweep here has no seat to close its panes from.
        window.__SEATS__ = window.__SEATS__.map((seat) => ({ ...seat, seat: false, term: null }));
        await window.__LEDGER_MOVED__(() => coordinatorSeats.every((seat) => seat.term === null));
        return window.__HISTORY__("/r/main");
      });
      ok(
        "⑫ the finished panes of a run whose coordinator sits in no pane of this window say 「판 3개 열림」 — no sweep here closes them — not 회수 중",
        seatless?.parts.length === 1 && seatless.parts[0].word === words.open3 && seatless.parts[0].tone === "open" &&
          !seatless.aria.includes(words.going),
        JSON.stringify(seatless),
      );
      const door = await scene.evaluate(async () => {
        const base = window.__ANSWER__.project_catalog;
        window.__ANSWER__.project_catalog = () => base().map((project) => ({
          ...project,
          worktrees: [...project.worktrees, {
            path: "/r/done", branch: "done", is_main: false, active: false, is_folder: false,
            ownership: "zerocode-managed", external_hidden: false, last_activity_ms: 9,
          }],
        }));
        await refreshWorktrees();
        // A released worker's work in a checkout no pane stands in, with no conversation this window knows.
        window.__LEDGER__ = [...window.__LEDGER__, {
          ...window.__LEDGER__[0], term: null, checkout: "/r/done", worker: "w-d", task: "끝난 워크트리 과업", task_id: "t-9910",
          state: "done", ledger: "released", reported: true, settled: true, session: null,
        }];
        const row = () => document.querySelector('.wt-agents[data-worktree-path="/r/done"] .wt-agent.is-retained');
        await window.__LEDGER_MOVED__(() => checkoutLedger.has("/r/done") && row() !== null);
        const opened = [];
        const real = window.openArtifacts;
        window.openArtifacts = (asked) => { opened.push(asked?.origin?.value ?? null); };
        try {
          row()?.click();
        } finally {
          window.openArtifacts = real;
        }
        return { tag: row()?.tagName ?? null, opened };
      });
      ok(
        "⑫ a finished worktree's work whose conversation this window does not know is a button, and a press on it opens what the work handed in",
        door.tag === "BUTTON" && JSON.stringify(door.opened) === JSON.stringify(["t-9910"]),
        JSON.stringify(door),
      );
    } finally {
      await scene.close();
    }
  }
}
