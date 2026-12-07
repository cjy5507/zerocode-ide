import { openWindowTestPage, recordBootPhases, waitBootSettled, WINDOW_MOTION_REST } from "./window-boot.mjs";
import { afterTurns } from "./conversation-after.mjs";
import { openPaneConversation, standZo } from "./conversation-parity.mjs";

/* The agents a zo session starts, in the sidebar (t-11827, t-11753).
 *
 * Reported 2026-09-28 from the person's own window: under a zo session row
 * the agents it had started stood in the main workspace's card — some at
 * work, some finished — and "에이전트가 다 보이지 않고, 눌러도 열리지 않는다":
 * a row's tooltip stood over the row below it, pressing a helper's row
 * brought forward the zo pane the person was already looking at, and the
 * arrow keys on a row moved the whole sidebar to another workspace. And
 * "agent가 done 상태여도 창을 걷어 내지 않고 화면에 계속 표시됨": a helper
 * that ran in a pane of its own kept its row, finished, between the working
 * ones.
 *
 * Every fixture here is built from the window's own events — `hook:agent`,
 * `hook:subagent`, `term:split` — the roads the backend speaks on, and the
 * page dies with the suite. No conversation of anybody's is read. */

export async function testSidebarAgents({ browser, origin, ok, faults }) {
  const { page } = await openWindowTestPage(browser, origin, { faults });
  try {
    await page.waitForFunction(() => projectsRead);
    await page.evaluate(async () => { setEveryProjectClosed(false); await refreshWorktrees(); });

    /* A zo session and what it started: two helpers at work inside zo, two
     * finished there, one at work in a pane of its own and one finished in
     * a pane of its own — the six of the report. Finished work gathers
     * under the one 「완료 N개」 line below the working rows, whichever road
     * it ran on, and opening that line shows each finished agent above it; a
     * finished pane the person is looking at stays out of the fold. The
     * same rule for a Claude Code lead and its finished team pane. */
    const folds = await page.evaluate(async () => {
      const seen = {};
      const tell = (name, payload) => {
        for (const handler of window.__LISTENERS__[name] ?? []) handler({ payload });
      };
      const term = await openTermTab({ placement: "tab" });
      const owner = tabOfTerm(term);
      const path = owner.worktree;
      const card = () => document.querySelector(`.wt-agents[data-worktree-path="${CSS.escape(path)}"]`);
      const drawn = () => [...(card()?.querySelectorAll(".wt-agent") ?? [])];
      paneAgents.set(term, "zo");
      tell("hook:agent", { term, state: "working", agent: "zo", session: "zo-lead", model: "claude-opus-5-5" });
      tell("hook:subagent", { term, rows: [
        { id: "in-1", name: "artifact-audit", state: "running", tool_calls: 76 },
        { id: "in-2", name: "explore·sidebar", state: "running", tool_calls: 4 },
        { id: "in-3", name: "deep-research·artifact-trends", state: "done", tool_calls: 47 },
        { id: "in-4", name: "plan·cleanup", state: "done", tool_calls: 5 },
        { id: "pane-w", name: "code-reviewer·live", state: "running", tool_calls: 9 },
        { id: "pane-d", name: "code-reviewer·Gemini design review", state: "done", tool_calls: 37 },
      ] });
      const working = term + 7100;
      const finished = term + 7101;
      tell("term:split", { parent: term, term: working, direction: "vertical", agent: "zo", helper: "pane-w" });
      tell("hook:agent", { term: working, state: "working", agent: "zo", session: "zo-w" });
      tell("term:split", { parent: term, term: finished, direction: "vertical", agent: "zo", helper: "pane-d" });
      tell("hook:agent", { term: finished, state: "done", agent: "zo", session: "zo-d" });
      // The person is looking at the lead, not at either helper pane.
      await focusAgentPane(path, owner.id, term, "zo");
      await window.__PAINTED__();
      const said = (node) => node.dataset.history
        ? `history:${node.dataset.history}`
        : node.dataset.sub ?? `term:${node.dataset.term === String(term) ? "lead" : node.dataset.term}`;
      seen.folded = drawn().map(said);
      seen.historyAfterWork = (() => {
        const rows = drawn();
        const history = rows.findIndex((node) => node.dataset.history);
        return history > 0 && rows.slice(history + 1).every((node) => !node.classList.contains("is-working"));
      })();
      drawn().find((node) => node.dataset.history)?.click();
      await window.__PAINTED__();
      seen.opened = drawn().map(said);
      drawn().find((node) => node.dataset.history)?.click();
      await window.__PAINTED__();
      // The finished pane on stage stands where it can be seen.
      await focusAgentPane(path, owner.id, finished, "zo");
      await window.__PAINTED__();
      seen.stagedStands = drawn().some((node) => node.dataset.term === String(finished) && !node.dataset.history);
      await focusAgentPane(path, owner.id, term, "zo");
      await window.__PAINTED__();

      // Claude Code: a lead and a finished team pane — the same rule.
      const lead = await openTermTab({ placement: "tab" });
      const leadTab = tabOfTerm(lead);
      tell("hook:agent", { term: lead, state: "working", agent: "claude", session: "cc-lead" });
      const mate = lead + 7200;
      tell("term:split", { parent: lead, term: mate, direction: "vertical", agent: "claude" });
      tell("hook:agent", { term: mate, state: "done", agent: "claude", session: "cc-mate" });
      await focusAgentPane(leadTab.worktree, leadTab.id, lead, "claude");
      await window.__PAINTED__();
      const ccRows = worktreeAgentRows(leadTab.worktree).filter((row) => row.term === lead || row.term === mate);
      seen.claudeFolded = ccRows.map((row) => row.history ? `history:${row.history}` : row.term === lead ? "lead" : "mate");

      for (const done of [mate, lead, finished, working]) tell("term:exited", { term: done });
      tell("hook:subagent", { term, rows: [] });
      window.__PANES__ = [];
      for (const tab of [...tabs]) dropTab(tab.id);
      for (const at of [...termViews.keys()]) dropTermView(at);
      return seen;
    });
    ok(
      "finished agents a zo session started fold under one 「완료 N개」 line below the working ones, whether they ran inside zo or in a pane of their own; opening it shows each; a finished pane on stage stays out; a Claude Code team pane folds the same way",
      JSON.stringify(folds.folded) === JSON.stringify(["term:lead", "in-1", "in-2", "pane-w", "history:3"]) &&
        folds.historyAfterWork &&
        // Opened, the line stays where it stood and the finished rows stand under it (t-95957, draft v4).
        JSON.stringify(folds.opened) ===
          JSON.stringify(["term:lead", "in-1", "in-2", "pane-w", "history:3", "in-3", "in-4", "pane-d"]) &&
        folds.stagedStands &&
        JSON.stringify(folds.claudeFolded) === JSON.stringify(["lead", "history:1"]),
      JSON.stringify(folds),
    );

    /* One agent changing shape leaves the other agents of its card standing (t-102869, review t-102362 #2).
     * A card whose rows could not all be re-dressed in place used to be rebuilt whole: the lead's row — nothing
     * had happened to it — got a new node, its ring started again from the top and a pointer on it lost its
     * hover. Now only the row that changed is built; the lead keeps its node, in place, and is never taken out. */
    const keyed = await page.evaluate(async () => {
      const tell = (name, payload) => {
        for (const handler of window.__LISTENERS__[name] ?? []) handler({ payload });
      };
      const term = await openTermTab({ placement: "tab" });
      const owner = tabOfTerm(term);
      const path = owner.worktree;
      const host = () => document.querySelector(`.wt-agents[data-worktree-path="${CSS.escape(path)}"]`);
      const rowOf = (at) => host()?.querySelector(`.wt-agent[data-term="${at}"]:not([data-history])`) ?? null;
      paneAgents.set(term, "zo");
      tell("hook:agent", { term, state: "working", agent: "zo", session: "zo-keyed-lead" });
      const mate = term + 7300;
      tell("term:split", { parent: term, term: mate, direction: "vertical", agent: "claude" });
      tell("hook:agent", { term: mate, state: "working", agent: "claude", session: "cc-keyed-mate" });
      await focusAgentPane(path, owner.id, term, "zo");
      await window.__PAINTED__();
      const lead = rowOf(term);
      const mateBefore = rowOf(mate);
      const taken = [];
      const watch = new MutationObserver((records) => {
        for (const record of records) for (const gone of record.removedNodes) taken.push(gone);
      });
      watch.observe(host(), { childList: true, subtree: true });
      // The second pane finishes: its row changes shape (state, place), the lead's does not.
      tell("hook:agent", { term: mate, state: "done", agent: "claude", session: "cc-keyed-mate" });
      await window.__PAINTED__();
      await window.__PAINTED__();
      watch.disconnect();
      const seen = {
        rows: [...host().querySelectorAll(".wt-agent")].map((node) => node.dataset.history ? `history:${node.dataset.history}` : node.dataset.term === String(term) ? "lead" : "mate"),
        leadBefore: Boolean(lead),
        mateBefore: Boolean(mateBefore),
        leadSame: lead !== null && rowOf(term) === lead && lead.isConnected,
        leadTaken: taken.some((gone) => gone === lead || (gone.nodeType === 1 && gone.contains(lead))),
        mateChanged: rowOf(mate) !== mateBefore,
        taken: taken.filter((gone) => gone.nodeType === 1).length,
      };
      for (const done of [mate, term]) tell("term:exited", { term: done });
      window.__PANES__ = [];
      for (const tab of [...tabs]) dropTab(tab.id);
      for (const at of [...termViews.keys()]) dropTermView(at);
      await window.__PAINTED__();
      return seen;
    });
    ok(
      "one agent of a card changing shape rebuilds only its own row: the lead's row keeps its node, in place, never taken out",
      keyed.leadBefore && keyed.mateBefore && keyed.leadSame && !keyed.leadTaken && keyed.mateChanged && keyed.taken > 0,
      JSON.stringify(keyed),
    );

    /* A paint that only rewrote words asks no animations (review t-103290 N2, N4). A row's state is in its classes,
     * so words written in place start no ring, and asking brought the style forward on every hook's paint for nothing.
     * Under reduced motion both of the sidebar's rings stand still, so a paint that swapped rows asks nothing either.
     * Counted on the sidebar's own nodes; a row that changes shape is the control that the count sees an ask. */
    const asking = await page.evaluate(async () => {
      const tell = (name, payload) => {
        for (const handler of window.__LISTENERS__[name] ?? []) handler({ payload });
      };
      const term = await openTermTab({ placement: "tab" });
      const owner = tabOfTerm(term);
      const path = owner.worktree;
      const host = () => document.querySelector(`.wt-agents[data-worktree-path="${CSS.escape(path)}"]`);
      const row = () => host()?.querySelector('.wt-agent[data-sub="asked-1"]') ?? null;
      const helper = (state, uses) => tell("hook:subagent", { term, rows: [
        { id: "asked-1", name: "explore·asked", state, tool_calls: uses },
      ] });
      paneAgents.set(term, "zo");
      tell("hook:agent", { term, state: "working", agent: "zo", session: "zo-asked-lead" });
      helper("running", 4);
      await focusAgentPane(path, owner.id, term, "zo");
      await window.__PAINTED__();
      const own = Element.prototype.getAnimations;
      window.__TURN_ASKS__ = { own, count: 0, term };
      Element.prototype.getAnimations = function (...args) {
        if (worktreeList.contains(this)) window.__TURN_ASKS__.count += 1;
        return own.apply(this, args);
      };
      const before = row();
      const usesBefore = before?.querySelector(".wt-agent-uses")?.textContent ?? "";
      window.__TURN_ASKS__.count = 0;
      helper("running", 5);
      flushAgentPaint();
      const words = {
        asks: window.__TURN_ASKS__.count,
        same: before !== null && row() === before && before.isConnected,
        uses: [usesBefore, row()?.querySelector(".wt-agent-uses")?.textContent ?? ""],
      };
      window.__TURN_ASKS__.count = 0;
      helper("done", 5);
      flushAgentPaint();
      const shape = { asks: window.__TURN_ASKS__.count, built: row() !== before };
      await window.__PAINTED__();
      return { words, shape };
    });
    await page.emulateMedia({ reducedMotion: "reduce" });
    const still = await page.evaluate(async () => {
      const { term } = window.__TURN_ASKS__;
      const tell = (name, payload) => {
        for (const handler of window.__LISTENERS__[name] ?? []) handler({ payload });
      };
      const host = document.querySelector(`.wt-agents[data-worktree-path="${CSS.escape(tabOfTerm(term).worktree)}"]`);
      const said = host?.dataset.said ?? "";
      // The preference reaches a media query the window holds at the next rendering update: WebKit answers a fresh
      // `matchMedia` at once and the held one only after a frame (Chromium both at once), as the OS's switch would.
      await window.__PAINTED__();
      window.__TURN_ASKS__.count = 0;
      tell("hook:subagent", { term, rows: [{ id: "asked-1", name: "explore·asked", state: "running", tool_calls: 6 }] });
      flushAgentPaint();
      return { asks: window.__TURN_ASKS__.count, painted: (host?.dataset.said ?? "") !== said };
    });
    await page.emulateMedia({ reducedMotion: WINDOW_MOTION_REST });
    await page.evaluate(async () => {
      const { own, term } = window.__TURN_ASKS__;
      Element.prototype.getAnimations = own;
      delete window.__TURN_ASKS__;
      const tell = (name, payload) => {
        for (const handler of window.__LISTENERS__[name] ?? []) handler({ payload });
      };
      tell("hook:subagent", { term, rows: [] });
      tell("term:exited", { term });
      window.__PANES__ = [];
      for (const tab of [...tabs]) dropTab(tab.id);
      for (const at of [...termViews.keys()]) dropTermView(at);
      await window.__PAINTED__();
    });
    ok(
      "a paint that only rewrote a row's words asks the sidebar's animations nothing; a row that changed shape is pinned",
      asking.words.same && asking.words.uses[0] !== asking.words.uses[1] && asking.words.asks === 0 &&
        asking.shape.built && asking.shape.asks > 0,
      JSON.stringify(asking),
    );
    ok(
      "under reduced motion a paint that swapped a card's rows asks the sidebar's animations nothing: both rings stand still",
      still.painted && still.asks === 0,
      JSON.stringify(still),
    );

    /* Two rows that change places keep their nodes (review t-102958 #5): a card whose rows only moved is not rebuilt —
     * each helper's row is the same node after the swap, the rows stand in the new order, and the row that did not
     * have to move (the lead's) is never taken out. */
    const reordered = await page.evaluate(async () => {
      const tell = (name, payload) => {
        for (const handler of window.__LISTENERS__[name] ?? []) handler({ payload });
      };
      const term = await openTermTab({ placement: "tab" });
      const owner = tabOfTerm(term);
      const path = owner.worktree;
      const host = () => document.querySelector(`.wt-agents[data-worktree-path="${CSS.escape(path)}"]`);
      const subOf = (id) => host()?.querySelector(`.wt-agent[data-sub="${id}"]`) ?? null;
      const lead = () => host()?.querySelector(`.wt-agent[data-term="${term}"]:not([data-sub]):not([data-history])`) ?? null;
      const order = () => [...(host()?.querySelectorAll(".wt-agent") ?? [])]
        .map((node) => node.dataset.sub ?? (node.dataset.term === String(term) ? "lead" : node.dataset.term));
      paneAgents.set(term, "zo");
      tell("hook:agent", { term, state: "working", agent: "zo", session: "zo-reorder" });
      const first = { id: "order-a", name: "explore·first", state: "running", tool_calls: 2 };
      const second = { id: "order-b", name: "plan·second", state: "running", tool_calls: 3 };
      tell("hook:subagent", { term, rows: [first, second] });
      await focusAgentPane(path, owner.id, term, "zo");
      await window.__PAINTED__();
      const before = { order: order(), lead: lead(), a: subOf("order-a"), b: subOf("order-b") };
      const taken = [];
      const watch = new MutationObserver((records) => {
        for (const record of records) for (const gone of record.removedNodes) taken.push(gone);
      });
      watch.observe(host(), { childList: true, subtree: true });
      tell("hook:subagent", { term, rows: [second, first] });
      await window.__PAINTED__();
      await window.__PAINTED__();
      watch.disconnect();
      const seen = {
        before: before.order,
        after: order(),
        aSame: before.a !== null && subOf("order-a") === before.a && before.a.isConnected,
        bSame: before.b !== null && subOf("order-b") === before.b && before.b.isConnected,
        leadSame: before.lead !== null && lead() === before.lead,
        leadTaken: taken.some((gone) => gone === before.lead || (gone.nodeType === 1 && gone.contains(before.lead))),
      };
      tell("hook:subagent", { term, rows: [] });
      tell("term:exited", { term });
      window.__PANES__ = [];
      for (const tab of [...tabs]) dropTab(tab.id);
      for (const at of [...termViews.keys()]) dropTermView(at);
      await window.__PAINTED__();
      return seen;
    });
    ok(
      "two agent rows that change places keep their own nodes and stand in the new order; the lead's row, which did not move, is never taken out",
      JSON.stringify(reordered.before) === JSON.stringify(["lead", "order-a", "order-b"]) &&
        JSON.stringify(reordered.after) === JSON.stringify(["lead", "order-b", "order-a"]) &&
        reordered.aSame && reordered.bSame && reordered.leadSame && !reordered.leadTaken,
      JSON.stringify(reordered),
    );

    /* Pressing a helper's row shows what that helper is doing. A helper
     * that runs inside its lead has no pane of its own; its row used to take
     * the person to the lead's pane — the pane already in front of them, so
     * the press seemed to do nothing. The row now opens the helper's own
     * conversation, the page its small reading hand opens. A helper whose
     * vendor left no conversation to read still goes to the lead's pane, and
     * the window says in one line why that is all there is to show. */
    const presses = await page.evaluate(async () => {
      const seen = {};
      const tell = (name, payload) => {
        for (const handler of window.__LISTENERS__[name] ?? []) handler({ payload });
      };
      const term = await openTermTab({ placement: "tab" });
      const owner = tabOfTerm(term);
      const path = owner.worktree;
      const drawn = () => [...(document.querySelector(`.wt-agents[data-worktree-path="${CSS.escape(path)}"]`)
        ?.querySelectorAll(".wt-agent") ?? [])];
      paneAgents.set(term, "zo");
      tell("hook:agent", { term, state: "working", agent: "zo", session: "zo-press" });
      tell("hook:subagent", { term, rows: [
        { id: "read-me", name: "artifact-audit", state: "running", tool_calls: 3 },
        { id: "no-page", name: "quiet-helper", state: "running", tool_calls: 1 },
      ] });
      await focusAgentPane(path, owner.id, term, "zo");
      await window.__PAINTED__();
      window.__ANSWER__.subagent_log = (args) => args.id === "read-me"
        ? { found: true, next: 1, turns: [{ role: "assistant", text: "reading the manifests" }] }
        : { found: false };
      const toasts = () => [...document.querySelectorAll(".toasts .toast")].map((node) => node.textContent);
      const before = toasts().length;
      drawn().find((node) => node.dataset.sub === "read-me")?.click();
      await new Promise((done) => setTimeout(done, 120));
      seen.pageOpened = activeTabId === `helper:${term}:read-me`;
      drawn().find((node) => node.dataset.sub === "no-page")?.click();
      await new Promise((done) => setTimeout(done, 120));
      seen.leadInFront = activeTabId === owner.id && owner.activePane === term;
      seen.said = toasts().slice(before);
      seen.wantSaid = t("session.subagentNoTranscript", "이 에이전트는 따로 볼 기록을 남기지 않아 부모 에이전트의 화면을 엽니다");
      delete window.__ANSWER__.subagent_log;
      tell("hook:subagent", { term, rows: [] });
      tell("term:exited", { term });
      window.__PANES__ = [];
      for (const tab of [...tabs]) dropTab(tab.id);
      for (const at of [...termViews.keys()]) dropTermView(at);
      return seen;
    });
    ok(
      "pressing a helper's row opens that helper's own conversation; one with nothing to read brings its lead forward and says why in one line",
      presses.pageOpened && presses.leadInFront &&
        presses.said.length === 1 && presses.said[0].includes(presses.wantSaid),
      JSON.stringify(presses),
    );

    /* zo's helpers, in the left list and on the page each one's row opens (t-164368). zo keeps
     * what a helper is in its own record beside the helper's transcript (`subagentType`,
     * `description`); the backend answers those two words as `about`, the way it answers the file
     * Claude Code writes beside its helper's (`a_zo_helpers_record_gives_its_kind_and_its_line_from_
     * beside_its_transcript`). zo names a helper by the line it was given — `debugger·<name>` for one
     * of a kind — so the page says the kind and the line each once: no badge beside a name that
     * opens with the kind, no title that is the name again. */
    const zoKind = await page.evaluate(async () => {
      const tell = (name, payload) => {
        for (const handler of window.__LISTENERS__[name] ?? []) handler({ payload });
      };
      const term = await openTermTab({ placement: "tab" });
      const owner = tabOfTerm(term);
      const path = owner.worktree;
      const drawn = () => [...(document.querySelector(`.wt-agents[data-worktree-path="${CSS.escape(path)}"]`)
        ?.querySelectorAll(".wt-agent") ?? [])];
      paneAgents.set(term, "zo");
      tell("hook:agent", { term, state: "working", agent: "zo", session: "zo-kind" });
      // The rows zo's `subagents` frame stands for its helpers: a label, the model, a count.
      tell("hook:subagent", { term, rows: [
        { id: "agent-1796662940617528", name: "debugger·Fix parser", state: "running", tool_calls: 3, model: "sample-model" },
        { id: "agent-1796662940617529", name: "survey the parser tree", state: "running", tool_calls: 7, model: "sample-model" },
      ] });
      await focusAgentPane(path, owner.id, term, "zo");
      await window.__PAINTED__();
      const about = {
        "agent-1796662940617528": { agent_type: "debugger", description: "Find where the lexer drops a token" },
        "agent-1796662940617529": { agent_type: "general-purpose", description: "survey the parser tree" },
      };
      window.__ANSWER__.subagent_log = (args) => ({
        found: true,
        next: 2,
        turns: [
          { role: "user", text: "The lexer drops the last token of a line. Read-only research. Report back in Korean." },
          { role: "assistant", text: "Reading the lexer." },
        ],
        about: about[args.id],
      });
      const rows = drawn();
      const seen = { rows: rows.map((node) => node.textContent), pages: {} };
      seen.underLead = ["agent-1796662940617528", "agent-1796662940617529"]
        .every((id) => rows.findIndex((node) => node.dataset.sub === id) > 0);
      for (const id of Object.keys(about)) {
        drawn().find((node) => node.dataset.sub === id)?.click();
        await new Promise((done) => setTimeout(done, 120));
        await pollHelperPages();
        await window.__PAINTED__();
        const head = document.querySelector("#worker-view .helper-head");
        const role = head?.querySelector(".helper-role") ?? null;
        seen.pages[id] = {
          opened: activeTabId === `helper:${term}:${id}`,
          name: head?.querySelector(".worker-name")?.textContent ?? null,
          role: role && !role.hidden ? role.textContent : null,
          title: document.querySelector("#worker-view .helper-brief-title")?.textContent ?? null,
        };
      }
      delete window.__ANSWER__.subagent_log;
      tell("hook:subagent", { term, rows: [] });
      tell("term:exited", { term });
      window.__PANES__ = [];
      for (const tab of [...tabs]) dropTab(tab.id);
      for (const at of [...termViews.keys()]) dropTermView(at);
      return seen;
    });
    const ofKind = zoKind.pages["agent-1796662940617528"] ?? {};
    const general = zoKind.pages["agent-1796662940617529"] ?? {};
    ok(
      "zo's helpers stand in the left list under their lead, and each one's page says its kind and the line it was given once: the line under a name that opens with the kind, the kind beside a name that is the line",
      zoKind.underLead &&
        ofKind.opened && ofKind.name === "debugger·Fix parser" && ofKind.role === null &&
        ofKind.title === "Find where the lexer drops a token" &&
        general.opened && general.name === "survey the parser tree" && general.role === "general-purpose" &&
        general.title === null,
      JSON.stringify(zoKind),
    );

    /* The keyboard reaches the same rows. Up and down move between the
     * agent rows of one card — they used to fall through to the list below
     * and move the whole window to another workspace — Home and End go to
     * the ends, Enter presses the row. Each row names itself to a screen
     * reader in one sentence: who, and in what state. */
    const keys = await page.evaluate(async () => {
      const seen = {};
      const tell = (name, payload) => {
        for (const handler of window.__LISTENERS__[name] ?? []) handler({ payload });
      };
      const term = await openTermTab({ placement: "tab" });
      const owner = tabOfTerm(term);
      const path = owner.worktree;
      paneAgents.set(term, "zo");
      tell("hook:agent", { term, state: "working", agent: "zo", session: "zo-keys" });
      tell("hook:subagent", { term, rows: [
        { id: "k-1", name: "first-helper", state: "running", tool_calls: 2 },
        { id: "k-2", name: "second-helper", state: "running", tool_calls: 0 },
        { id: "k-3", name: "third-helper", state: "done", tool_calls: 8 },
      ] });
      await focusAgentPane(path, owner.id, term, "zo");
      await window.__PAINTED__();
      window.__KEYS_PATH__ = path;
      window.__KEYS_TERM__ = term;
      const rows = [...document.querySelector(`.wt-agents[data-worktree-path="${CSS.escape(path)}"]`).querySelectorAll(".wt-agent")];
      seen.names = rows.map((node) => node.getAttribute("aria-label") ?? "");
      seen.wantWorking = bucketWord("working");
      rows[0].focus();
      return seen;
    });
    const where = () => page.evaluate(() => {
      const rows = [...document.querySelector(`.wt-agents[data-worktree-path="${CSS.escape(window.__KEYS_PATH__)}"]`).querySelectorAll(".wt-agent")];
      return { at: rows.indexOf(document.activeElement), of: rows.length, workspace: activeWorktreePath };
    });
    const start = await where();
    await page.keyboard.press("ArrowDown");
    const down = await where();
    await page.keyboard.press("End");
    const end = await where();
    await page.keyboard.press("ArrowUp");
    const up = await where();
    await page.keyboard.press("Home");
    const home = await where();
    await page.keyboard.press("ArrowDown");
    await page.evaluate(() => {
      window.__ANSWER__.subagent_log = () => ({ found: true, next: 1, turns: [{ role: "assistant", text: "first" }] });
    });
    await page.keyboard.press("Enter");
    await page.waitForTimeout(120);
    const entered = await page.evaluate(() => {
      const opened = activeTabId === `helper:${window.__KEYS_TERM__}:k-1`;
      delete window.__ANSWER__.subagent_log;
      const term = window.__KEYS_TERM__;
      for (const handler of window.__LISTENERS__["term:exited"] ?? []) handler({ payload: { term } });
      window.__PANES__ = [];
      for (const tab of [...tabs]) dropTab(tab.id);
      for (const at of [...termViews.keys()]) dropTermView(at);
      return opened;
    });
    const moves = { start, down, end, up, home, entered, ...keys };
    ok(
      "the arrow keys move between one card's agent rows without leaving the workspace, Home and End reach the ends, Enter opens the row, and each row names who it is and its state",
      start.at === 0 && down.at === 1 && end.at === end.of - 1 && up.at === end.of - 2 && home.at === 0 &&
        [down, end, up, home].every((one) => one.workspace === start.workspace) &&
        entered &&
        keys.names.length >= 3 && keys.names.every(Boolean) &&
        keys.names[1].includes("first-helper") && keys.names[1].includes(keys.wantWorking),
      JSON.stringify(moves),
    );

    /* A row's tooltip — the full words a narrow row cuts — stands beside the
     * row, off the list, rather than below it over the next agent. */
    const tip = await page.evaluate(async () => {
      const seen = {};
      const tell = (name, payload) => {
        for (const handler of window.__LISTENERS__[name] ?? []) handler({ payload });
      };
      const term = await openTermTab({ placement: "tab" });
      const owner = tabOfTerm(term);
      const path = owner.worktree;
      paneAgents.set(term, "zo");
      tell("hook:agent", { term, state: "working", agent: "zo", session: "zo-tip" });
      tell("hook:subagent", { term, rows: [
        { id: "t-1", name: "code-reviewer·Gemini design review of the knowledge graph plates", state: "running", tool_calls: 37 },
        { id: "t-2", name: "artifact-audit", state: "running", tool_calls: 76 },
        { id: "t-3", name: "deep-research·artifact-trends", state: "running", tool_calls: 47 },
      ] });
      await focusAgentPane(path, owner.id, term, "zo");
      await window.__PAINTED__();
      const rows = [...document.querySelector(`.wt-agents[data-worktree-path="${CSS.escape(path)}"]`).querySelectorAll(".wt-agent")];
      const target = rows.find((node) => node.dataset.sub === "t-1");
      target.focus();
      const pill = document.querySelector(".tooltip");
      seen.shown = pill ? !pill.hidden && pill.textContent.includes("code-reviewer") : false;
      const box = pill.getBoundingClientRect();
      const overlaps = (other) => {
        const at = other.getBoundingClientRect();
        return box.left < at.right && at.left < box.right && box.top < at.bottom && at.top < box.bottom;
      };
      seen.covers = rows.filter((node) => node !== target && overlaps(node)).map((node) => node.dataset.sub ?? node.dataset.term);
      seen.inWindow = box.left >= 0 && box.right <= window.innerWidth && box.top >= 0 && box.bottom <= window.innerHeight;
      target.blur();
      tell("hook:subagent", { term, rows: [] });
      tell("term:exited", { term });
      window.__PANES__ = [];
      for (const tab of [...tabs]) dropTab(tab.id);
      for (const at of [...termViews.keys()]) dropTermView(at);
      return seen;
    });
    ok(
      "an agent row's tooltip stands beside the row and covers no other agent row",
      tip.shown && tip.covers.length === 0 && tip.inWindow,
      JSON.stringify(tip),
    );

    /* Thirty agents under one zo session — fifteen at work, fifteen
     * finished and opened out — are all reachable: every row the model
     * lists is drawn, and each, scrolled to, is the thing under the
     * pointer at its own centre. */
    const reach = await page.evaluate(async () => {
      const seen = {};
      const tell = (name, payload) => {
        for (const handler of window.__LISTENERS__[name] ?? []) handler({ payload });
      };
      const term = await openTermTab({ placement: "tab" });
      const owner = tabOfTerm(term);
      const path = owner.worktree;
      paneAgents.set(term, "zo");
      tell("hook:agent", { term, state: "working", agent: "zo", session: "zo-thirty" });
      tell("hook:subagent", { term, rows: Array.from({ length: 30 }, (_, at) => ({
        id: `many-${at}`, name: `helper-${at}`, state: at % 2 ? "done" : "running", tool_calls: at,
      })) });
      agentHistoryShown.add(term);
      await focusAgentPane(path, owner.id, term, "zo");
      await window.__PAINTED__();
      const host = document.querySelector(`.wt-agents[data-worktree-path="${CSS.escape(path)}"]`);
      const rows = [...host.querySelectorAll(".wt-agent")];
      seen.model = worktreeAgentRows(path).length;
      seen.drawn = rows.length;
      const hidden = [];
      for (const node of rows) {
        node.scrollIntoView({ block: "center" });
        const box = node.getBoundingClientRect();
        const hit = document.elementFromPoint(box.left + Math.min(box.width / 2, 40), box.top + box.height / 2);
        if (!hit || !node.contains(hit)) hidden.push(node.dataset.sub ?? node.dataset.history ?? node.dataset.term);
      }
      seen.hidden = hidden;
      agentHistoryShown.delete(term);
      tell("hook:subagent", { term, rows: [] });
      tell("term:exited", { term });
      window.__PANES__ = [];
      for (const tab of [...tabs]) dropTab(tab.id);
      for (const at of [...termViews.keys()]) dropTermView(at);
      return seen;
    });
    ok(
      "thirty agents under one zo session are all drawn and each can be reached and pressed",
      reach.drawn === reach.model && reach.model === 32 && reach.hidden.length === 0,
      JSON.stringify(reach),
    );
  } finally {
    await page.close();
  }
}

/* A pane's row says 「변경 N」 while its last finished answer holds changes nobody opened in review, and its
 * card's foot counts those panes as 「검토 대기 N」 (t-95969 G2). Only a conversation the window already holds is
 * read — a pane whose conversation is not open says nothing — and opening the review is what clears both. */
export async function testSidebarReviewMark({ browser, origin, ok, faults }) {
  const { page } = await openWindowTestPage(browser, origin, { faults, before: recordBootPhases });
  try {
    // The boot seats the stage after the list is read (`restoreActiveWorktreeTab`), and it puts forward the first tab
    // of the workspace that holds an agent. Begun before that, on WebKit two runs in three, the boot came after this
    // scene had opened its two zo panes and put the other pane's tab in front: the conversation this scene opened
    // stood behind it, and waiting for its turns to show ran out at 30 s.
    await waitBootSettled(page);
    await page.waitForFunction(() => projectsRead);
    await page.evaluate(async () => { setEveryProjectClosed(false); await refreshWorktrees(); });
    await standZo(page);
    const other = await page.evaluate(async () => {
      const term = await openTermTab({ placement: "tab" });
      paneAgents.set(term, "zo");
      for (const heard of window.__LISTENERS__["hook:agent"] ?? []) heard({ payload: { term, state: "done", agent: "zo", session: "other-session" } });
      return term;
    });
    await openPaneConversation(page, afterTurns);
    // The other pane's conversation is not held: a view the window opened for it on its own is let go, so
    // its row has nothing to read but its hook word.
    await page.evaluate((other) => { paneChats.delete(other); }, other);
    const look = () => page.evaluate((other) => {
      const term = activePaneOf(currentTab());
      const path = tabOfTerm(term).worktree;
      const card = document.querySelector(`.wt-agents[data-worktree-path="${CSS.escape(path)}"]`)?.closest(".wt-node");
      const mark = (at) => card?.querySelector(`.wt-agent[data-term="${at}"] .wt-agent-changes`)?.textContent ?? null;
      const foot = card?.querySelector(".wt-review-foot");
      return { held: mark(term), other: mark(other), foot: foot && !foot.hidden ? foot.textContent : null,
        otherRow: Boolean(card?.querySelector(`.wt-agent[data-term="${other}"]`)), otherHeld: paneChats.has(other) };
    }, other);
    await page.evaluate(async () => {
      const term = activePaneOf(currentTab());
      paneSessions.set(term, { agent: "zo", session: { id: "after-session" } });
      for (const heard of window.__LISTENERS__["hook:agent"] ?? []) heard({ payload: { term, state: "done", agent: "zo", session: "after-session" } });
      await pollHelperPages();
      paintPaneChat(term);
      for (let beat = 0; beat < 3; beat += 1) await window.__PAINTED__();
    });
    await page.waitForFunction(() => document.querySelector(".wt-agent .wt-agent-changes") !== null, null, { timeout: 3000 }).catch(() => {});
    const before = await look();
    ok("A held pane whose last answer changed files nobody reviewed says 「변경 N」 on its row", before.held === "변경 1", JSON.stringify(before));
    ok("A pane whose conversation the window does not hold says nothing", before.other === null && before.otherRow && !before.otherHeld, JSON.stringify(before));
    ok("The worktree card's foot counts the panes waiting for review", before.foot === "검토 대기 1", JSON.stringify(before));
    await page.locator(".pane-chat .chat-head-review:not([hidden])").click();
    await page.evaluate(async () => { for (let beat = 0; beat < 3; beat += 1) await window.__PAINTED__(); });
    await page.waitForFunction(() => document.querySelector(".wt-agent .wt-agent-changes") === null, null, { timeout: 3000 }).catch(() => {});
    const after = await look();
    ok("Opening the review marks the change seen and the foot stands only while something waits", after.held === null && after.foot === null, JSON.stringify(after));
  } finally {
    await page.close();
  }
}
