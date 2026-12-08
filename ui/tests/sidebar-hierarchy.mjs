import { openWindowTestPage } from "./window-boot.mjs";

/* A coordinator's workers stand under its row in the branch list, every time (t-139200).
 *
 * The person, 11-30 22:5x, over a photo of the sidebar: 「코디가 소환한 워커 밑으로 계층형으로 표시되야하는데 지금은
 * 그게 잘안되어있어 될때도있고 안될때도있고」. Reproduced on the window's own roads (`hook:agent`, `ledger:changed` over
 * `ledger_agents` and `coordinator_seats`, `project_catalog`, `term:exited`) with a fake ledger: a worker stood under
 * its coordinator only while the window had not restarted — `paneParents` was the one edge the rows read, the window
 * and the backend keep it in memory, and a restart empties it. Who opened the coordinator's pane changed nothing.
 *
 *   ① the same checkout, after a restart (`paneParents` empty) and before: the worker stands under its coordinator
 *      from the ledger's seat, one step in with its elbow;
 *   ② the seat moves while the rows stand: handed to another pane (a new generation) the worker stands under that pane,
 *      before a restart too; with the seat empty, or the worker's pane taken over by the person, the ledger names no
 *      seat and the worker stands where the pane that opened it puts it — under it before a restart, a root after;
 *      it comes back under the seat when the ledger names one again; the seated pane ending leaves it a root. No row
 *      is lost, and a row whose depth moved wears its new indent;
 *   ③ a pane the ledger holds no run of — a helper's split — stands under the pane that opened it, and follows its
 *      worker's depth as the worker's seat goes and comes;
 *   ④ the depth is drawn (t-140292). The person, 12-01 13:57, over the before/after pictures of ①: 「이런 뎁스 느낌이
 *      아닌데.. 너무 워커랑 코디랑 같은위치인데」. Measured on those pictures: the worker's row stood 1px LEFT of its
 *      coordinator's — the chevron's seat stood on root rows only, so it took back the one step a row under another is
 *      indented by. Every row keeps the seat now: a row under another has its state mark a step right of its parent's,
 *      at each depth, and the rows under one parent keep one column whether or not they have rows of their own;
 *   ⑤ the guide reads (t-141733): the line that ties a row to the one above it is 2:1 or more against its ground,
 *      on a selected card and on one that is not, in both themes — it was 1.02:1 on a selected light card. 3:1 was
 *      asked first and made the dark tree louder than the card it stands in (12-02, 「미감이 떨어지는거같지 않아」):
 *      the indent of ④ says who stands under whom, the line follows it (t-144282);
 *   ⑥ a worker in a checkout of its own stands once (t-165510). The person, 12-08, over two photos of the sidebar:
 *      「지금 판에 같은 봇이 2개식 표시된다는거야..」 — such a worker stood twice, a line under its coordinator
 *      (`coordinatorCrew`, 12-01) and its row in its own checkout's card. It stands under its coordinator now, in the
 *      shape a worker in the coordinator's checkout has, with its helper; its checkout keeps its place on the list and
 *      its branch's words, and is not counted as one with no agent window. Where the coordinator's card is not on the
 *      list, the worker stands in its own card — once either way;
 *   ⑦ the title of a checkout a coordinator sits in (t-165510). In the same photos the default checkout's card, two
 *      coordinators in it, was titled with the task of one of their workers — half an hour before, with the task of a
 *      review worker that had finished there. The card reads its roots only, as its title's own rule says
 *      (`worktreeWorkFacts`), and a checkout a coordinator sits in is not named after the work a released worker
 *      finished in it: it keeps its own name. A checkout no coordinator sits in is still named after the work finished
 *      in it (t-10993);
 *   ⑧ a worker's open question (t-165510). The crew line under the coordinator said 「답 기다림」 first of all; a worker
 *      in a checkout of its own stands under its coordinator now, and its own row says it — in the status word's place,
 *      in the crew line's tone — and still stands when the person folds the coordinator's lineage;
 *   ⑨ the working edge (t-165510). A checkout's card turns an edge of its own only where no working row shows
 *      (`.wt-flow`, 「카드 속 카드」). A worker in a checkout of its own works under its coordinator, in another card: the
 *      row is on the list, so its checkout's card turns none — as 1.1.200 turned none, the row standing in the card.
 *      With the agent rows switched off no card shows a row, and the edge is the checkout's again;
 *   ⑩ the line of a checkout whose worker stands under its coordinator (t-165510). Its card draws no row of its own, and
 *      its branch line still says where the work there stands: a question open and answered, the hand-in, the landing —
 *      each as it happens, as 1.1.200 said it with the worker's row in the card;
 *   ⑪ a question is not folded away (review I6). A card that holds more than one agent shows what is at work and folds
 *      what is over; a coordinator parked off the stage (its tab closed, its agent running on), every turn under it
 *      over, with a worker waiting for an answer under it, is not over. */

const RUN = "run-hier";
const LEAD = 9801;
const WORKER = 9802;
const NEXT = 9803;
const HELPER = 9804;
const AWAY = 9805;
const SECOND = 9806;

/* One scene on a fresh page: the coordinator's pane and the worker's in /r/main, the worker's ledger row and its run's
 * seat, and the catalog (main and an idle checkout). `parented` is the window before a restart: `paneParents` holds
 * the edge the pane's opening left. */
async function standScene(page, { parented }) {
  await page.setViewportSize({ width: 1280, height: 1400 });
  await page.waitForFunction(() => projectsRead);
  await page.evaluate(async ({ lead, worker, parented, run }) => {
    setLocale("ko", { persist: false });
    setEveryProjectClosed(false);
    setPanelWidth("sidebar", 313);
    const tell = (name, payload) => {
      for (const handler of window.__LISTENERS__[name] ?? []) handler({ payload });
    };
    window.__TELL__ = tell;
    const pane = (term, worktree) => {
      tabs.push({ kind: "term", worktree, id: `tab-${term}`, layout: { type: "leaf", term } });
      paneAgents.set(term, "claude");
      tell("hook:agent", { term, state: "working", agent: "claude", session: `s-${term}`, model: "claude-opus-5-5" });
    };
    window.__PANE__ = pane;
    pane(lead, "/r/main");
    pane(worker, "/r/main");
    if (parented) paneParents.set(worker, lead);
    window.__LEDGER__ = [{
      run, worker: `w-${worker}`, agent: "claude", state: "working", ledger: "active", hearing: "pending", hearing_at: 1,
      term: worker, checkout: "/r/main", task: "계층 과업", task_id: `t-${worker}`, reported: false, failed: false,
      settled: false, session: null, at: 1,
      review: { verified: false, merged: false, deployed: false, written: false, author: null },
      review_since_ms: null, closed: null, asking: false, wall: null, model: null, effort: null, handed_in: null,
      kept: null, taken_over: false,
    }];
    window.__SEAT__ = { term: lead, held: true };
    window.__ANSWER__.coordinator_seats = () => [{
      run, name: "계층 런", seat: true, term: window.__SEAT__.term, held: window.__SEAT__.held,
      generation: window.__SEAT__.generation ?? 1, vacated_ms: null,
    }];
    const landing = (ahead) => ({
      state: ahead > 0 ? "unlanded" : "no_commits", detached: false, ahead, dirty: false, dirty_checked_ms: Date.now() - 1000,
      compare_ref: "origin/main", ref_updated_ms: Date.now() - 86_400_000,
    });
    const trees = [
      { path: "/r/main", branch: "main", is_main: true, active: true, landing: landing(0) },
      { path: "/r/idle", branch: "wt/idle", is_main: false, active: false, landing: landing(1) },
    ];
    window.__ANSWER__.project_catalog = () => [{
      name: "r", path: "/r",
      external: { visibility: "show", legacy: false, authoritative: true, shown: 0, hidden: [], prompt: false, inbox: [] },
      worktrees: trees.map((one, at) => ({
        path: one.path, branch: one.branch, is_main: one.is_main, active: one.active, is_folder: false,
        ownership: "zerocode-managed", external_hidden: false, last_activity_ms: at, task_id: null, landing: one.landing,
      })),
    }];
    window.__ANSWER__.set_sidebar_view = () => null;
    setSidebarView({ groupBy: "repo", layout: "branches" });
    await refreshWorktrees();
    window.__SETTLE__ = async () => {
      for (let round = 0; round < 3; round += 1) {
        await window.__PAINTED__();
        await new Promise((done) => setTimeout(done, 120));
      }
    };
    window.__LEDGER_MOVED__ = async () => {
      for (const listener of window.__LISTENERS__["ledger:changed"] ?? []) listener({ payload: Date.now() });
      for (let tries = 0; tries < 80 && paneLedger.size < 1; tries += 1) await new Promise((done) => setTimeout(done, 25));
      await refreshWorktrees();
      await window.__SETTLE__();
    };
    await window.__LEDGER_MOVED__();
    // The agent rows the coordinator's card draws, in the order they stand.
    window.__ROWS__ = () => {
      const host = document.querySelector('.wt-agents[data-worktree-path="/r/main"]');
      return host && !host.hidden ? agentRowsOf(host)
        .filter((one) => !one.classList.contains("is-crew") && !one.classList.contains("is-history"))
        .map((one) => ({
          term: Number(one.dataset.term),
          depth: Number(one.dataset.depth ?? 0),
          elbow: one.style.getPropertyValue("--card-depth") !== "",
          // Where the row's state mark starts, in whole pixels: what the eye reads a row's depth from. Its place in
          // the row's layout (`offsetLeft`), not its painted box — the working ring turns, and a turned box reads up
          // to 2px left of where it stands. -1: the row has no mark.
          mark: (() => {
            const dot = one.querySelector(".wt-agent-dot");
            if (dot === null) return -1;
            // A glyph mark is an svg: it has no place in the row's layout to ask for, and it does not turn.
            if (!(dot instanceof HTMLElement)) return Math.round(dot.getBoundingClientRect().left);
            return Math.round(one.getBoundingClientRect().left + one.clientLeft + dot.offsetLeft);
          })(),
          // How far in from the start of the row's own room (past its border and padding) the mark stands: 0 when
          // nothing stands before it. -1: no mark to ask.
          inset: (() => {
            const dot = one.querySelector(".wt-agent-dot");
            return dot instanceof HTMLElement ? Math.round(dot.offsetLeft - parseFloat(getComputedStyle(one).paddingLeft)) : -1;
          })(),
          // How far the row's last word runs past the room the row's words have — its right edge less its padding —
          // in whole pixels (0: it fits).
          spill: (() => {
            const last = one.lastElementChild;
            if (last === null) return 0;
            const room = one.getBoundingClientRect().right - parseFloat(getComputedStyle(one).paddingRight);
            return Math.max(0, Math.round(last.getBoundingClientRect().right - room));
          })(),
          // How far it runs past the row's own box, its padding and all, in whole pixels (0: it stands inside the row).
          past: (() => {
            const last = one.lastElementChild;
            return last === null ? 0 : Math.max(0, Math.round(last.getBoundingClientRect().right - one.getBoundingClientRect().right));
          })(),
          seat: Math.round(one.querySelector(":scope > .wt-agent-fold.is-quiet")?.getBoundingClientRect().width ?? -1),
        })) : [];
    };
  }, { lead: LEAD, worker: WORKER, parented, run: RUN });
}

const rows = (page) => page.evaluate(() => window.__ROWS__());
const rowOf = (drawn, term) => drawn.find((row) => row.term === term) ?? null;
/* The least a row under another is drawn in from it: the chevron's box (`.wt-agent-fold`, 16px). */
const STEP_IN = 16;
/* A row under another: one step in with its elbow, the first row above it one step out is that other's, and it is
 * DRAWN a step in — its state mark right of the other's (④). */
const standsUnder = (drawn, term, lead) => {
  const at = drawn.findIndex((row) => row.term === term);
  if (at < 0 || !drawn[at].elbow || drawn[at].depth < 1) return false;
  for (let above = at - 1; above >= 0; above -= 1) {
    if (drawn[above].depth < drawn[at].depth) {
      return drawn[above].term === lead && drawn[above].depth === drawn[at].depth - 1
        && drawn[at].mark >= 0 && drawn[above].mark >= 0 && drawn[at].mark - drawn[above].mark >= STEP_IN;
    }
  }
  return false;
};
const isRoot = (drawn, term) => rowOf(drawn, term)?.depth === 0 && rowOf(drawn, term)?.elbow === false;
const seatMoves = (page, seat) => page.evaluate(async (next) => {
  window.__SEAT__ = next;
  await window.__LEDGER_MOVED__();
}, seat);

export async function testSidebarHierarchy({ browser, origin, ok, faults }) {
  for (const parented of [false, true]) {
    const when = parented ? "before a restart (paneParents holds the edge)" : "after a restart (paneParents empty)";
    // Where the ledger names no seat for the worker, the pane that opened it decides — and a restart forgot it.
    const unseated = (drawn) => (parented ? standsUnder(drawn, WORKER, LEAD) : isRoot(drawn, WORKER));
    const unseatedWords = parented ? "it stands under the pane that opened it, as before" : "it stands as a root";
    const { page } = await openWindowTestPage(browser, origin, { faults });
    try {
      /* ① the same checkout. */
      await standScene(page, { parented });
      const edges = await page.evaluate(() => paneParents.size);
      const stood = await rows(page);
      ok(
        `① a worker in its coordinator's checkout stands under the coordinator's row, one step in with its elbow, ${when}`,
        edges === (parented ? 1 : 0) && standsUnder(stood, WORKER, LEAD) && isRoot(stood, LEAD) && stood.length === 2,
        JSON.stringify({ edges, stood }),
      );

      /* ② the seat vacated: the ledger names nobody for the worker's run. */
      await seatMoves(page, { term: null, held: false, generation: 2 });
      const vacated = await rows(page);
      ok(
        `② the seat vacated: the ledger names no seat for the worker — ${unseatedWords} — and no row is lost, ${when}`,
        unseated(vacated) && isRoot(vacated, LEAD) && vacated.length === 2,
        JSON.stringify(vacated),
      );

      /* ② the seat handed to another pane, a new generation. */
      await page.evaluate(({ next }) => window.__PANE__(next, "/r/main"), { next: NEXT });
      await seatMoves(page, { term: NEXT, held: true, generation: 3 });
      const handed = await rows(page);
      ok(
        `② the seat handed to another pane: the worker stands under the pane that sits in it now, ${when}`,
        standsUnder(handed, WORKER, NEXT) && !standsUnder(handed, WORKER, LEAD) && isRoot(handed, LEAD) && isRoot(handed, NEXT)
          && handed.length === 3,
        JSON.stringify(handed),
      );

      /* ② the person takes the worker's pane over: it answers to no seat. */
      await page.evaluate(async () => {
        window.__LEDGER__[0].taken_over = true;
        await window.__LEDGER_MOVED__();
      });
      const taken = await rows(page);
      ok(
        `② the person took the worker's pane over: it leaves the seat's pane — ${unseatedWords}, ${when}`,
        unseated(taken) && !standsUnder(taken, WORKER, NEXT) && taken.length === 3,
        JSON.stringify(taken),
      );

      /* ② and handed back: the ledger names the seat again. */
      await page.evaluate(async () => {
        window.__LEDGER__[0].taken_over = false;
        await window.__LEDGER_MOVED__();
      });
      const back = await rows(page);
      ok(
        `② the pane handed back: the worker stands under the seat's pane again, wearing that depth, ${when}`,
        standsUnder(back, WORKER, NEXT) && back.length === 3,
        JSON.stringify(back),
      );

      /* ② the seated coordinator's pane ends while the ledger still names it. */
      await page.evaluate(async ({ next }) => {
        const at = tabs.findIndex((tab) => tab.id === `tab-${next}`);
        if (at >= 0) tabs.splice(at, 1);
        window.__TELL__("term:exited", { term: next });
        await window.__SETTLE__();
      }, { next: NEXT });
      const ended = await rows(page);
      ok(
        `② the seated coordinator's pane ends: the worker is a root, its elbow gone, and not lost, ${when}`,
        isRoot(ended, WORKER) && rowOf(ended, NEXT) === null && ended.length === 2,
        JSON.stringify(ended),
      );
    } finally {
      await page.close();
    }
  }

  /* ③ a pane the ledger holds no run of, under a worker whose seat goes and comes. */
  {
    const { page } = await openWindowTestPage(browser, origin, { faults });
    try {
      await standScene(page, { parented: false });
      await page.evaluate(async ({ helper, worker }) => {
        window.__PANE__(helper, "/r/main");
        paneParents.set(helper, worker);
        await window.__LEDGER_MOVED__();
      }, { helper: HELPER, worker: WORKER });
      const split = await rows(page);
      ok(
        "③ a pane the ledger holds no run of stands under the pane that opened it: a helper's split under its worker, two steps in",
        standsUnder(split, HELPER, WORKER) && rowOf(split, HELPER)?.depth === 2 && standsUnder(split, WORKER, LEAD) && split.length === 3,
        JSON.stringify(split),
      );
      await seatMoves(page, { term: null, held: false, generation: 2 });
      const dropped = await rows(page);
      ok(
        "③ the worker's seat vacated: the worker is a root and its helper follows it one step out — one step in, not two",
        isRoot(dropped, WORKER) && standsUnder(dropped, HELPER, WORKER) && rowOf(dropped, HELPER)?.depth === 1 && dropped.length === 3,
        JSON.stringify(dropped),
      );
      await seatMoves(page, { term: LEAD, held: true, generation: 3 });
      const reseated = await rows(page);
      ok(
        "③ the seat taken again: the worker stands under it and its helper two steps in again",
        standsUnder(reseated, WORKER, LEAD) && standsUnder(reseated, HELPER, WORKER) && rowOf(reseated, HELPER)?.depth === 2
          && reseated.length === 3,
        JSON.stringify(reseated),
      );

      /* ④ the depth is drawn: a second pane under the coordinator, with no rows of its own, beside the worker (which
       * has its helper). */
      await page.evaluate(async ({ next, lead }) => {
        window.__PANE__(next, "/r/main");
        paneParents.set(next, lead);
        await window.__LEDGER_MOVED__();
      }, { next: NEXT, lead: LEAD });
      const deep = await rows(page);
      const mark = (term) => rowOf(deep, term)?.mark ?? NaN;
      ok(
        "④ a row under another is drawn a step in from it at each depth: the worker's state mark right of its coordinator's, the helper's right of its worker's",
        [LEAD, WORKER, HELPER, NEXT].every((term) => mark(term) >= 0)
          && mark(WORKER) - mark(LEAD) >= STEP_IN && mark(HELPER) - mark(WORKER) >= STEP_IN && deep.length === 4,
        JSON.stringify(deep),
      );
      ok(
        "④ the rows under one parent keep one column: a pane with no rows of its own starts where its sibling with a chevron does",
        standsUnder(deep, NEXT, LEAD) && rowOf(deep, NEXT)?.depth === 1 && mark(NEXT) === mark(WORKER),
        JSON.stringify(deep),
      );

      /* ④ and the seat is the first thing to go where there is no room: at the narrowest sidebar the row under the
       * coordinator still shows its state and its clock inside the column — its seat has given the room back. Two
       * steps in there is less room than the row's words need whatever the seat does: that seat is gone altogether,
       * and it leaves no gap behind — the mark stands at the very start of the row's room.
       * Inside the row is the row's own box. Its words reach into its padding only once the seat is gone, and how far
       * depends on the platform's Hangul face: 3px of the 4 on the Windows runner, none on macOS (run 47953471440, the
       * same Chromium on both). A word past the row's box, or in its padding beside a seat with room left, is red. */
      const wide = rowOf(deep, NEXT);
      await page.evaluate(async () => {
        setPanelWidth("sidebar", PANEL_BOUNDS.sidebar.min);
        await window.__SETTLE__();
      });
      const narrow = await rows(page);
      const tight = rowOf(narrow, NEXT);
      ok(
        "④ at the narrowest sidebar a row under another keeps its last word inside the row: its quiet seat gives way first",
        wide?.seat > 0 && wide?.spill === 0 && tight?.past === 0 && tight?.seat >= 0 && tight?.seat < wide.seat
          && (tight?.spill === 0 || tight?.seat === 0),
        JSON.stringify({ wide, narrow }),
      );
      ok(
        "④ a seat that has given way altogether leaves no gap behind: two steps in at the narrowest sidebar, the mark stands at the start of the row's room",
        rowOf(deep, HELPER)?.inset > 0 && rowOf(narrow, HELPER)?.seat === 0 && rowOf(narrow, HELPER)?.inset === 0,
        JSON.stringify({ wide: rowOf(deep, HELPER), narrow: rowOf(narrow, HELPER) }),
      );

      /* ⑤ the guide reads (t-141733). Measured on 1.1.185: the line that ties a row to the row above it was
       * `--edge-rule`, 1.53:1 on the dark ground and 1.02:1 on a selected light card — drawn, and not seen. The card's
       * rail, the row's stem and its elbow are at least 2:1 against the card they stand on and against a card that is
       * not selected, in both themes. Not 3:1: the line is not what carries the meaning — ④'s indent is — and at
       * 3:1 the dark tree outshone its card (t-144282). Computed styles, composited down to the page — never a
       * screenshot. */
      const guide = await page.evaluate(async ({ worker }) => {
        const rgba = (text) => {
          const srgb = /^color\(srgb\s+([\d.eE+-]+)\s+([\d.eE+-]+)\s+([\d.eE+-]+)(?:\s*\/\s*([\d.eE+-]+%?))?\)$/.exec(text.trim());
          if (srgb) {
            const a = srgb[4] === undefined ? 1 : (srgb[4].endsWith("%") ? parseFloat(srgb[4]) / 100 : parseFloat(srgb[4]));
            return [parseFloat(srgb[1]) * 255, parseFloat(srgb[2]) * 255, parseFloat(srgb[3]) * 255, a];
          }
          const parts = text.match(/[\d.]+%?/g) ?? [];
          if (!/^rgba?\(/.test(text.trim()) || parts.length < 3) return null;
          const a = parts[3] === undefined ? 1 : (parts[3].endsWith("%") ? parseFloat(parts[3]) / 100 : parseFloat(parts[3]));
          return [parseFloat(parts[0]), parseFloat(parts[1]), parseFloat(parts[2]), a];
        };
        const over = (top, under) => top.slice(0, 3).map((c, at) => c * top[3] + under[at] * (1 - top[3])).concat(1);
        // What a node stands on: every ground from the page down to it, each laid over the one beneath.
        const groundOf = (node) => {
          const chain = [];
          for (let at = node; at; at = at.parentElement) chain.unshift(at);
          let ground = [255, 255, 255, 1];
          for (const at of chain) {
            const paint = rgba(getComputedStyle(at).backgroundColor);
            if (paint && paint[3] > 0) ground = over(paint, ground);
          }
          return ground;
        };
        const luminance = (c) => {
          const [r, g, b] = c.slice(0, 3).map((v) => {
            const s = v / 255;
            return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
          });
          return 0.2126 * r + 0.7152 * g + 0.0722 * b;
        };
        const contrast = (a, b) => {
          const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
          return Math.round(((hi + 0.05) / (lo + 0.05)) * 100) / 100;
        };
        const read = {};
        for (const theme of ["dark", "light"]) {
          document.documentElement.dataset.theme = theme;
          await window.__SETTLE__();
          const host = document.querySelector('.wt-agents[data-worktree-path="/r/main"]');
          const row = agentRowsOf(host).find((one) => Number(one.dataset.term) === worker);
          const other = document.querySelector('.wt-row[data-worktree-path="/r/idle"]');
          if (!row || !other) { read[theme] = null; continue; }
          const lines = [
            getComputedStyle(host, "::before").borderLeftColor,
            getComputedStyle(row, "::before").borderLeftColor,
            getComputedStyle(row, "::after").borderTopColor,
          ].map(rgba);
          const here = groundOf(row);
          const away = groundOf(other);
          // The ground a card stands on once it owns agent rows and is not the active one (t-144282) — the card most
          // of the tree is drawn on. Read from the real rule: the idle card wears the class for one read, its
          // 200ms ground transition off, so the read is the rule's value and not the transition's first frame.
          const card = other.closest(".wt-node");
          const wore = card.style.transition;
          card.style.transition = "none";
          card.classList.add("has-agents");
          const grouped = groundOf(other);
          card.classList.remove("has-agents");
          card.style.transition = wore;
          read[theme] = lines.map((line) => (line === null ? null : {
            here: contrast(over(line, here), here),
            away: contrast(over(line, away), away),
            grouped: contrast(over(line, grouped), grouped),
            // Above 1 only if the class painted a ground: a read that fell back to the bare plane is not `grouped`.
            step: contrast(grouped, away),
          }));
        }
        return read;
      }, { worker: WORKER });
      const reads = (theme) => Array.isArray(guide[theme]) && guide[theme].length === 3
        && guide[theme].every((one) => one !== null && one.here >= 2 && one.away >= 2 && one.grouped >= 2 && one.step > 1);
      ok(
        "⑤ the guide that ties a row to the row above it reads at 2:1 or more — on its own card, on the ground a card takes once it owns agent rows, and on a bare one, dark and light",
        reads("dark") && reads("light"),
        JSON.stringify(guide),
      );
    } finally {
      await page.close();
    }
  }

  /* ⑥ a worker in a checkout of its own, with a helper at work inside it, beside the worker in the coordinator's. */
  {
    const { page } = await openWindowTestPage(browser, origin, { faults });
    try {
      await standScene(page, { parented: false });
      await page.evaluate(async ({ away }) => {
        tabs.push({ kind: "term", worktree: "/r/idle", id: `tab-${away}`, layout: { type: "leaf", term: away } });
        paneAgents.set(away, "claude");
        window.__TELL__("hook:agent", { term: away, state: "working", agent: "claude", session: `s-${away}`, model: "claude-opus-5-5" });
        window.__TELL__("hook:subagent", { term: away, rows: [{ id: "h-away", name: "explore", state: "running", tool_calls: 3 }] });
        window.__LEDGER__ = [...window.__LEDGER__, {
          ...window.__LEDGER__[0], term: away, worker: `w-${away}`, checkout: "/r/idle", task: "제 작업 트리 과업", task_id: `t-${away}`,
        }];
        await window.__LEDGER_MOVED__();
        for (let tries = 0; tries < 80 && !paneLedger.has(away); tries += 1) await new Promise((done) => setTimeout(done, 25));
        await window.__SETTLE__();
      }, { away: AWAY });
      // How many times each agent stands in the whole list — its own row, or a line under a coordinator that names it —
      // and how the rows that name the worker elsewhere are drawn.
      const read = () => page.evaluate(({ lead, worker, away }) => {
        const drawn = [...worktreeList.querySelectorAll(".wt-agents:not([hidden]) .wt-agent")];
        const stands = Object.fromEntries([lead, worker, away].map((term) => [term, drawn.filter((one) =>
          !one.classList.contains("is-history") && one.dataset.sub === undefined
            && (one.classList.contains("is-crew") ? one.dataset.crewTerm === String(term) : one.dataset.term === String(term))).length]));
        const host = (path) => document.querySelector(`.wt-agents[data-worktree-path="${path}"]`);
        const rowIn = (path, term) => host(path)?.querySelector(`.wt-agent[data-term="${term}"]:not(.is-crew):not(.is-history):not([data-sub])`) ?? null;
        const shape = (node) => (node ? {
          role: node.dataset.role ?? "",
          task: node.querySelector(".wt-agent-meta .wt-agent-task")?.textContent ?? "",
          lead: node.querySelector(".wt-agent-meta .wt-agent-lead")?.textContent ?? "",
        } : null);
        const line = document.querySelector('.wt-row[data-worktree-path="/r/idle"]');
        return {
          stands,
          away: shape(rowIn("/r/main", away)),
          home: shape(rowIn("/r/idle", away)),
          worker: shape(rowIn("/r/main", worker)),
          helper: Number(host("/r/main")?.querySelector(`.wt-agent[data-term="${away}"][data-sub="h-away"]`)?.dataset.depth ?? -1),
          line: line ? line.querySelector(".wt-title")?.textContent ?? "" : null,
          listed: [...worktreeOrder],
          seatless: projectSeatless === null ? null : [...projectSeatless],
        };
      }, { lead: LEAD, worker: WORKER, away: AWAY });
      const once = await read();
      const drawn = await rows(page);
      ok(
        "⑥ a worker in a checkout of its own stands once in the list — under its coordinator, one step in — and so does every other agent",
        Object.values(once.stands).every((count) => count === 1) && standsUnder(drawn, AWAY, LEAD) && standsUnder(drawn, WORKER, LEAD)
          && once.home === null,
        JSON.stringify({ once, drawn }),
      );
      ok(
        "⑥ it is drawn as the worker in the coordinator's checkout is — a worker, its task and its coordinator on its second line — and its helper stands under it",
        once.away?.role === "worker" && once.away.task === `t-${AWAY}` && once.away.lead !== "" && once.away.lead === once.worker?.lead
          && once.helper === 2,
        JSON.stringify(once),
      );
      ok(
        "⑥ its checkout keeps its place on the list and its task's words, and is not counted as a checkout with no agent window",
        once.listed.includes("/r/idle") && once.line === "제 작업 트리 과업" && Array.isArray(once.seatless) && !once.seatless.includes("/r/idle"),
        JSON.stringify(once),
      );
      // (review I2) What the virtual list guesses an unmeasured card's height from: the card's shape, read off the rows that
      // stand in it — none in the worker's checkout, the worker and its helper in the coordinator's.
      const shapes = await page.evaluate(() => {
        const drawn = (path) => [...(document.querySelector(`.wt-agents[data-worktree-path="${path}"]:not([hidden])`)
          ?.querySelectorAll(".wt-agent") ?? [])].length;
        return {
          idle: sidebarRowKind("/r/idle"), none: sidebarRowKind("/r/none"),
          main: sidebarRowKind("/r/main"), drawnMain: drawn("/r/main"), drawnIdle: drawn("/r/idle"),
        };
      });
      ok(
        "⑥ the virtual list guesses that checkout's card in the shape it is drawn in — no agent row — and the coordinator's with the rows that stand in it",
        shapes.drawnIdle === 0 && shapes.idle === shapes.none && shapes.main.split("/")[0] === String(shapes.drawnMain),
        JSON.stringify(shapes),
      );
      const went = await page.evaluate(({ away }) => {
        const node = document.querySelector(`.wt-agents[data-worktree-path="/r/main"] .wt-agent[data-term="${away}"]:not(.is-crew):not(.is-history):not([data-sub])`);
        const seen = [];
        const real = window.focusAgentPane;
        window.focusAgentPane = (...args) => { seen.push(args.slice(0, 3)); return Promise.resolve(); };
        try {
          node?.click();
        } finally {
          window.focusAgentPane = real;
        }
        return seen;
      }, { away: AWAY });
      ok(
        "⑥ a press on that worker's row goes to its own pane, in its own checkout",
        JSON.stringify(went) === JSON.stringify([["/r/idle", `tab-${AWAY}`, AWAY]]),
        JSON.stringify(went),
      );
      await page.evaluate(async () => {
        hideDefaultBranchWorkspaces = true;
        await refreshWorktrees();
        await window.__SETTLE__();
      });
      const alone = await read();
      ok(
        "⑥ with the coordinator's card off the list (the default branch hidden), the worker stands in its own card — still once",
        !alone.listed.includes("/r/main") && alone.stands[AWAY] === 1 && alone.home?.role === "worker" && alone.away === null,
        JSON.stringify(alone),
      );
      await page.evaluate(async () => {
        hideDefaultBranchWorkspaces = false;
        await refreshWorktrees();
        await window.__SETTLE__();
      });
    } finally {
      await page.close();
    }
  }

  /* ⑦ the photo's default checkout: two runs' coordinators, the second's worker beside them, then that worker gone. */
  {
    const { page } = await openWindowTestPage(browser, origin, { faults });
    try {
      await standScene(page, { parented: false });
      await page.evaluate(async ({ second }) => {
        window.__PANE__(second, "/r/main");
        const first = window.__ANSWER__.coordinator_seats;
        window.__ANSWER__.coordinator_seats = () => [...first(),
          { run: "run-hier-b", name: "둘째 런", seat: true, term: second, held: true, generation: 1, vacated_ms: null }];
        await window.__LEDGER_MOVED__();
        for (let tries = 0; tries < 80 && !coordinatorSeats.some((seat) => seat.term === second); tries += 1) {
          await new Promise((done) => setTimeout(done, 25));
        }
        await window.__SETTLE__();
      }, { second: SECOND });
      // A card's title, its own name and the task id beside the title.
      const card = (path) => page.evaluate((path) => {
        const row = document.querySelector(`.wt-row[data-worktree-path="${path}"]`);
        return row ? {
          title: row.querySelector(".wt-title")?.textContent ?? "",
          label: row.dataset.label ?? "",
          id: row.querySelector(".wt-task-id:not([hidden])")?.textContent ?? "",
        } : null;
      }, path);
      const live = { main: await card("/r/main"), depth: (await rows(page)).find((one) => one.term === WORKER)?.depth ?? -1 };
      ok(
        "⑦ a checkout two coordinators sit in, a worker under one of them, is called by its own name — not by that worker's task",
        live.depth === 1 && live.main !== null && live.main.label !== "" && live.main.title === live.main.label && live.main.id === "",
        JSON.stringify(live),
      );
      // The worker hands in and is released: its pane ends, and the ledger keeps its finished work for the checkout.
      // Another worker finished its own checkout, where no coordinator sits.
      await page.evaluate(async ({ worker }) => {
        const released = (row, over) => ({ ...row, term: null, state: "waiting", ledger: "released", hearing: "gone",
          reported: true, settled: true, progress: { stage: "report_only" }, ...over });
        window.__LEDGER__ = [
          released(window.__LEDGER__[0], { task: "검수 r7", task_id: "t-9890" }),
          released(window.__LEDGER__[0], { worker: "w-9891", checkout: "/r/idle", task: "끝난 제 과업", task_id: "t-9891" }),
        ];
        const at = tabs.findIndex((tab) => tab.id === `tab-${worker}`);
        if (at >= 0) tabs.splice(at, 1);
        window.__TELL__("term:exited", { term: worker });
        for (const listener of window.__LISTENERS__["ledger:changed"] ?? []) listener({ payload: Date.now() });
        for (let tries = 0; tries < 80 && checkoutLedger.size < 2; tries += 1) await new Promise((done) => setTimeout(done, 25));
        await refreshWorktrees();
        await window.__SETTLE__();
      }, { worker: WORKER });
      const settled = { main: await card("/r/main"), idle: await card("/r/idle"), kept: await page.evaluate(() => checkoutLedger.size) };
      ok(
        "⑦ nor, once that worker is released, by the task it finished there — while a checkout no coordinator sits in still is",
        settled.kept === 2 && settled.main?.title === settled.main?.label && settled.main?.id === ""
          && settled.idle?.title === "끝난 제 과업" && settled.idle?.id === "t-9891",
        JSON.stringify(settled),
      );
    } finally {
      await page.close();
    }
  }

  /* ⑧ a worker in a checkout of its own that opened a question, its turn over while it waits for the answer. */
  {
    const { page } = await openWindowTestPage(browser, origin, { faults });
    try {
      await standScene(page, { parented: false });
      await page.evaluate(async ({ away }) => {
        tabs.push({ kind: "term", worktree: "/r/idle", id: `tab-${away}`, layout: { type: "leaf", term: away } });
        paneAgents.set(away, "claude");
        for (const state of ["working", "done"]) {
          window.__TELL__("hook:agent", { term: away, state, agent: "claude", session: `s-${away}`, model: "claude-opus-5-5" });
        }
        window.__LEDGER__ = [...window.__LEDGER__, {
          ...window.__LEDGER__[0], term: away, worker: `w-${away}`, checkout: "/r/idle", task: "물음 연 과업", task_id: `t-${away}`,
          asking: true,
        }];
        await window.__LEDGER_MOVED__();
        for (let tries = 0; tries < 80 && paneLedger.get(away)?.asking !== true; tries += 1) {
          await new Promise((done) => setTimeout(done, 25));
        }
        await window.__SETTLE__();
      }, { away: AWAY });
      // The worker's row under the coordinator: its status word, that word's ink against the asking tone the crew line
      // wore (`--signal-you`, read in the row's own place), what the row says to a reader that hears it, and its depth.
      const read = () => page.evaluate(({ away }) => {
        const node = document.querySelector(
          `.wt-agents[data-worktree-path="/r/main"] .wt-agent[data-term="${away}"]:not(.is-crew):not(.is-history):not([data-sub])`,
        );
        if (node === null || node.getClientRects().length === 0) return null;
        const state = node.querySelector(":scope > .wt-agent-state");
        const probe = document.createElement("span");
        probe.style.color = "var(--signal-you)";
        node.appendChild(probe);
        const you = getComputedStyle(probe).color;
        probe.remove();
        return {
          word: state?.textContent ?? "",
          ink: state ? getComputedStyle(state).color : "",
          you,
          label: node.getAttribute("aria-label") ?? "",
          depth: Number(node.dataset.depth ?? -1),
          ancestry: node.classList.contains("is-ancestry"),
          asking: node.classList.contains("is-asking"),
        };
      }, { away: AWAY });
      const open = await read();
      ok(
        "⑧ a worker in a checkout of its own that opened a question says 「답 기다림」 on its row under the coordinator, in the tone its crew line said it in",
        open !== null && open.word === "답 기다림" && open.ink === open.you && open.label.includes("답 기다림") && open.depth === 1,
        JSON.stringify(open),
      );
      // The person folds the coordinator's lineage: a question waiting under it still stands, as its crew line did.
      await page.evaluate(async ({ lead }) => {
        flipAgentFold(lead);
        await window.__SETTLE__();
      }, { lead: LEAD });
      const folded = await read();
      await page.evaluate(async ({ lead }) => {
        flipAgentFold(lead);
        await window.__SETTLE__();
      }, { lead: LEAD });
      ok(
        "⑧ with the coordinator's lineage folded, the worker that waits for an answer still stands under it, saying so",
        folded !== null && folded.word === "답 기다림" && !folded.ancestry,
        JSON.stringify(folded),
      );
      // (review I4) the pane asks the person itself — its own hook says so — and then the question is answered.
      const hook = (state) => page.evaluate(async ({ away, state }) => {
        window.__TELL__("hook:agent", { term: away, state, agent: "claude", session: `s-${away}`, model: "claude-opus-5-5" });
        await window.__SETTLE__();
      }, { away: AWAY, state });
      await hook("needs-attention");
      const attention = await read();
      await hook("done");
      const again = await read();
      await page.evaluate(async ({ away }) => {
        window.__LEDGER__ = window.__LEDGER__.map((row) => (row.term === away ? { ...row, asking: false } : row));
        for (const listener of window.__LISTENERS__["ledger:changed"] ?? []) listener({ payload: Date.now() });
        for (let tries = 0; tries < 80 && paneLedger.get(away)?.asking !== false; tries += 1) {
          await new Promise((done) => setTimeout(done, 25));
        }
        await window.__SETTLE__();
      }, { away: AWAY });
      const answered = await read();
      const said = await page.evaluate(() => ({ attention: bucketWord("attention"), asking: t("agent.crew.asking", "답 기다림") }));
      ok(
        "⑧ the pane asking the person itself says its own 「확인 필요」 before the question's 「답 기다림」, and says 「답 기다림」 again once it stops",
        attention !== null && attention.word === said.attention && again !== null && again.word === said.asking && again.asking,
        JSON.stringify({ attention, again }),
      );
      ok(
        "⑧ once the question is answered the row says its own word again — not 「답 기다림」, not in the question's tone, not in its name",
        answered !== null && answered.word !== "" && answered.word !== said.asking && !answered.asking
          && answered.ink !== answered.you && !answered.label.includes(said.asking),
        JSON.stringify(answered),
      );
    } finally {
      await page.close();
    }
  }

  /* ⑨ a worker at work in a checkout of its own: the row turns under the coordinator, the checkout's card stays still. */
  {
    const { page } = await openWindowTestPage(browser, origin, { faults });
    try {
      await standScene(page, { parented: false });
      await page.evaluate(async ({ away }) => {
        tabs.push({ kind: "term", worktree: "/r/idle", id: `tab-${away}`, layout: { type: "leaf", term: away } });
        paneAgents.set(away, "claude");
        window.__TELL__("hook:agent", { term: away, state: "working", agent: "claude", session: `s-${away}`, model: "claude-opus-5-5" });
        window.__LEDGER__ = [...window.__LEDGER__, {
          ...window.__LEDGER__[0], term: away, worker: `w-${away}`, checkout: "/r/idle", task: "제 체크아웃 과업", task_id: `t-${away}`,
        }];
        await window.__LEDGER_MOVED__();
        for (let tries = 0; tries < 80 && !paneLedger.has(away); tries += 1) {
          await new Promise((done) => setTimeout(done, 25));
        }
        await window.__SETTLE__();
      }, { away: AWAY });
      // The checkout's card: its dot, whether its own edge is drawn, and the mark that leaves it off; and the worker's
      // row in the coordinator's card, shown and at work.
      const read = () => page.evaluate(({ away }) => {
        const node = document.querySelector('.wt-agents[data-worktree-path="/r/idle"]')?.closest(".wt-node") ?? null;
        const edge = node?.querySelector(":scope > .wt-flow") ?? null;
        const row = document.querySelector(
          `.wt-agents[data-worktree-path="/r/main"] .wt-agent[data-term="${away}"]:not(.is-crew):not(.is-history):not([data-sub])`,
        );
        return {
          dot: node?.querySelector(":scope > .wt-row > .wt-dot")?.dataset.state ?? "",
          edge: edge ? getComputedStyle(edge).display : "missing",
          marked: node?.hasAttribute("data-working-away") ?? false,
          rowWorks: row !== null && row.getClientRects().length > 0 && row.classList.contains("is-working"),
        };
      }, { away: AWAY });
      const working = await read();
      ok(
        "⑨ a checkout whose working worker stands under its coordinator in another card turns no working edge of its own",
        working.dot === "working" && working.rowWorks && working.marked && working.edge === "none",
        JSON.stringify(working),
      );
      // The agent rows switched off (a card setting): no card shows the row, so the checkout's own edge says the work.
      const set = (off) => page.evaluate(async (off) => {
        if (off) document.documentElement.dataset.worktreeCardOff = "agents";
        else delete document.documentElement.dataset.worktreeCardOff;
        await window.__SETTLE__();
      }, off);
      await set(true);
      const rowless = await read();
      await set(false);
      ok(
        "⑨ with the agent rows switched off, that checkout's card turns its own edge: no row shows the work",
        rowless.dot === "working" && rowless.edge !== "none" && rowless.edge !== "missing",
        JSON.stringify(rowless),
      );
      // The worker's turn ends: nothing of that checkout works in another card, and the mark goes with it.
      await page.evaluate(async ({ away }) => {
        window.__TELL__("hook:agent", { term: away, state: "done", agent: "claude", session: `s-${away}`, model: "claude-opus-5-5" });
        await window.__SETTLE__();
      }, { away: AWAY });
      const rested = await read();
      ok(
        "⑨ once that worker's turn ends the checkout's card carries no mark of work standing elsewhere",
        !rested.marked && rested.edge === "none",
        JSON.stringify(rested),
      );
    } finally {
      await page.close();
    }
  }

  /* ⑩ a worker in a checkout of its own, under its coordinator, asks, hands in and lands. */
  {
    const { page } = await openWindowTestPage(browser, origin, { faults });
    try {
      await standScene(page, { parented: false });
      await page.evaluate(async ({ away }) => {
        tabs.push({ kind: "term", worktree: "/r/idle", id: `tab-${away}`, layout: { type: "leaf", term: away } });
        paneAgents.set(away, "claude");
        window.__TELL__("hook:agent", { term: away, state: "working", agent: "claude", session: `s-${away}`, model: "claude-opus-5-5" });
        window.__LEDGER__ = [...window.__LEDGER__, {
          ...window.__LEDGER__[0], term: away, worker: `w-${away}`, checkout: "/r/idle", task: "제 체크아웃 과업", task_id: `t-${away}`,
        }];
        await window.__LEDGER_MOVED__();
        for (let tries = 0; tries < 80 && !paneLedger.has(away); tries += 1) await new Promise((done) => setTimeout(done, 25));
        await window.__SETTLE__();
      }, { away: AWAY });
      // The ledger moves the worker's row on, and the window hears it as it does: `ledger:changed`, the list itself not
      // rebuilt around it. A turn's end rides the hook when there is one.
      const says = (over, hook = null) => page.evaluate(async ({ away, over, hook }) => {
        window.__LEDGER__ = window.__LEDGER__.map((row) => (row.term === away ? { ...row, ...over } : row));
        if (hook) window.__TELL__("hook:agent", { term: away, state: hook, agent: "claude", session: `s-${away}`, model: "claude-opus-5-5" });
        for (const listener of window.__LISTENERS__["ledger:changed"] ?? []) listener({ payload: Date.now() });
        const heard = () => {
          const facts = paneLedger.get(away);
          return facts !== undefined && ["asking", "reported", "ledger", "progress"].every((key) =>
            !(key in over) || JSON.stringify(facts[key]) === JSON.stringify(over[key]));
        };
        for (let tries = 0; tries < 80 && !heard(); tries += 1) await new Promise((done) => setTimeout(done, 25));
        await window.__SETTLE__();
      }, { away: AWAY, over, hook });
      // The checkout's branch line, as it is shown — its task id, its stage, what holds its work back, who works there —
      // whether the worker's row still stands under the coordinator, and whether the checkout's card draws a row itself.
      const line = () => page.evaluate(({ away }) => {
        const row = document.querySelector('.wt-row[data-worktree-path="/r/idle"]');
        const shown = (name) => {
          const node = row?.querySelector(name);
          return node && !node.hidden ? node.textContent : "";
        };
        const under = document.querySelector(
          `.wt-agents[data-worktree-path="/r/main"] .wt-agent[data-term="${away}"]:not(.is-crew):not(.is-history):not([data-sub])`,
        );
        return {
          id: shown(".wt-task-id"), stage: shown(".wt-stage"), blocker: shown(".wt-blocker"), worker: shown(".wt-worker"),
          under: under !== null && under.getClientRects().length > 0,
          own: [...document.querySelectorAll('.wt-agents[data-worktree-path="/r/idle"] .wt-agent')]
            .some((node) => node.getClientRects().length > 0),
        };
      }, { away: AWAY });
      const seated = await line();
      await says({ asking: true });
      const asked = await line();
      await says({ asking: false });
      const answered = await line();
      ok(
        "⑩ a worker in a checkout of its own, standing under its coordinator, opens a question and has it answered: its checkout's line says so and then stops saying it",
        seated.under && seated.id === `t-${AWAY}` && seated.worker.includes(`w-${AWAY}`) && seated.blocker === ""
          && asked.under && asked.blocker === "답을 기다림" && answered.under && answered.blocker === "",
        JSON.stringify({ seated, asked, answered }),
      );
      await says({ state: "done", ledger: "reclaimable", reported: true, progress: { stage: "report_only" } }, "done");
      const handed = await line();
      await says({
        progress: { stage: "merged" }, review: { verified: true, merged: true, deployed: false, written: true, author: null },
      });
      const landed = await line();
      // Landed, its row folds into the coordinator's 「완료 N개」: the checkout's card still draws no row of its own.
      ok(
        "⑩ it hands in and its work lands: its checkout's line says 「넘김 끝 · 검토 대기」, no longer names it at work, and then says 「착지됨」",
        handed.under && handed.stage === "넘김 끝 · 검토 대기" && handed.worker === "" && handed.id === `t-${AWAY}`
          && !landed.own && landed.stage === "착지됨",
        JSON.stringify({ handed, landed }),
      );
    } finally {
      await page.close();
    }
  }

  /* ⑪ a coordinator parked off the stage, every turn under it over but a worker's question, another agent at work beside. */
  {
    const { page } = await openWindowTestPage(browser, origin, { faults });
    try {
      await standScene(page, { parented: false });
      const stood = await page.evaluate(async ({ lead, worker, away, second }) => {
        tabs.push({ kind: "term", worktree: "/r/idle", id: `tab-${away}`, layout: { type: "leaf", term: away } });
        paneAgents.set(away, "claude");
        window.__LEDGER__ = [...window.__LEDGER__, {
          ...window.__LEDGER__[0], term: away, worker: `w-${away}`, checkout: "/r/idle", task: "물음 연 과업", task_id: `t-${away}`,
          asking: true,
        }];
        for (const term of [lead, worker, away]) {
          window.__TELL__("hook:agent", { term, state: "done", agent: "claude", session: `s-${term}`, model: "claude-opus-5-5" });
        }
        // The coordinator's tab is closed while its agent runs on: its pane is parked, its row stands from there.
        const at = tabs.findIndex((tab) => tab.id === `tab-${lead}`);
        if (at >= 0) tabs.splice(at, 1);
        detachedAgents.set(lead, "/r/main");
        // Another agent at work in that checkout, on the stage: the card shows what is at work and folds what is over.
        window.__PANE__(second, "/r/main");
        setActiveTab(`tab-${second}`);
        await window.__LEDGER_MOVED__();
        for (let tries = 0; tries < 80 && paneLedger.get(away)?.asking !== true; tries += 1) {
          await new Promise((done) => setTimeout(done, 25));
        }
        await window.__SETTLE__();
        const host = document.querySelector('.wt-agents[data-worktree-path="/r/main"]');
        const node = host?.querySelector(`.wt-agent[data-term="${away}"]:not(.is-crew):not(.is-history):not([data-sub])`) ?? null;
        return {
          shown: node !== null && node.getClientRects().length > 0,
          word: node?.querySelector(":scope > .wt-agent-state")?.textContent ?? "",
          second: host?.querySelector(`.wt-agent[data-term="${second}"]`) !== null,
          parked: detachedAgents.has(lead),
        };
      }, { lead: LEAD, worker: WORKER, away: AWAY, second: SECOND });
      ok(
        "⑪ a worker's open question under a coordinator parked off the stage is not folded away with what is over, beside another agent at work in that checkout",
        stood.parked && stood.second && stood.shown && stood.word === "답 기다림",
        JSON.stringify(stood),
      );
    } finally {
      await page.close();
    }
  }
}
