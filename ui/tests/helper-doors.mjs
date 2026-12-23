/* The doors to a conversation, clicked the way a person clicks them.
 *
 * A helper's own page — the screen that shows what it was asked, what it did and what it reported —
 * opens from the sidebar's reading hand on a helper's row (`workers.mjs` and `sidebar-agents.mjs` press
 * that hand and the row), and from the board, where a card opens the look at its pane. This file presses
 * the board's doors: the card, then the footer's 「대화로 보기」 of the look, and the inspector's button.
 *
 *   - a card for a pane (a ledger-seated worker included) → the pane's conversation, up, in its own tab;
 *   - a card for a helper → the helper's page; a helper whose vendor left nothing to read falls back to
 *     the parent's pane and says why in one line, as the sidebar does;
 *   - a card only the ledger knows (`worker:`) has no conversation this window can read, and its button
 *     says so and opens nothing;
 *   - the card's own press is still the look at the pane's screen, and the title bar's 「터미널 | 대화」
 *     toggle and the parent's input are not changed by any of it.
 * Every fixture is built from the window's own roads (`hook:agent`, `hook:subagent`, a card from
 * `boardCardNode`), and the page dies with the suite.
 *
 * And looking at helpers one after another takes one seat on the strip (`testHelperGlance`): each press left a tab of
 * its own behind, wearing the terminal's picture, until a strip of six terminals held twenty (2026-12-23). */
import { pathToFileURL } from "node:url";
import { resolve } from "node:path";
import { chromium, createWindowServer, foldConversations, openWindowTestPage } from "./window-boot.mjs";

/* A helper's page is a glance, as a file opened from the tree is: the next helper looked at takes its seat, and a
 * double-click on its tab keeps it. A glanced file and a glanced helper never take each other's seat. */
export async function testHelperGlance(browser, origin, ok) {
  const { page, faults } = await openWindowTestPage(browser, origin);
  try {
    const seen = await page.evaluate(async () => {
      const seen = {};
      const term = await openTermTab({ placement: "tab" });
      const owner = tabOfTerm(term);
      paneAgents.set(term, "claude");
      window.__ANSWER__.read_text_file = () => ({ text: "x\n", mtime: 1, size: 2 });
      window.__ANSWER__.subagent_log = () => ({ found: true, next: 1, turns: [{ role: "assistant", text: "reading" }] });
      const look = async (id, state = "done") => {
        await openHelperPage({ term, agent: "claude", worktree: owner.worktree, tab: owner }, { id, name: `helper ${id}`, state });
        await window.__PAINTED__();
      };
      const pages = () => tabs.filter((tab) => tab.id.startsWith("helper:")).map((tab) => tab.id.split(":").at(-1)).join(" ");
      const files = () => tabs.filter((tab) => tab.kind === "file").length;
      const node = (id) => document.querySelector(`.tab[data-tab="${CSS.escape(`helper:${term}:${id}`)}"]`);
      // The window comes back with a file it was glancing at, and a helper's page already stands as a glance.
      await look("z");
      window.__ANSWER__.stage_layouts = () => ({ root: { type: "leaf" }, focused: 0,
        groups: [{ active: 0, tabs: [{ kind: "file", path: "/tmp/zerocode-window-test/back.rs", preview: true }] }] });
      await restoreStageLayout(activeWorktreePath);
      delete window.__ANSWER__.stage_layouts;
      seen.cameBack = tabs.filter((tab) => tab.preview).map((tab) => tab.kind).sort().join(" ");
      await openFile("/tmp/zerocode-window-test/glanced.rs", { preview: true });
      for (const id of ["a", "b", "c"]) await look(id);
      seen.oneSeat = pages();
      seen.fileStays = files();
      await openFile("/tmp/zerocode-window-test/next.rs", { preview: true });
      seen.afterAnotherFile = { files: files(), pages: pages() };
      await look("c");
      seen.face = node("c").querySelector(".tab-kind").dataset.agentIcon ?? null;
      node("c").dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
      await look("d");
      await look("e");
      seen.kept = pages();
      // From the conversation to a helper's page, and the conversation rings: the next helper is not a look at it.
      setActiveTab(owner.id);
      await look("e");
      noteBell(term);
      await look("f");
      seen.stillRings = bellRang.has(term);
      // The parent's terminal closes first, the page after it: nothing is kept for the next terminal to take that id.
      seen.held = paneLifecycle.holds(term).filter((name) => name.startsWith("helper")).length;
      setConfirmCloseRunning(false);
      closeTab(owner.id);
      for (let time = 0; time < 100 && tabs.includes(owner); time += 1) await new Promise((done) => setTimeout(done, 20));
      seen.parentGone = !tabs.includes(owner) && tabs.some((tab) => tab.id === `helper:${term}:f`);
      closeTab(`helper:${term}:f`);
      seen.left = paneLifecycle.holds(term).filter((name) => name.startsWith("helper"));
      return seen;
    });
    ok("three helpers looked at one after another take one seat on the strip, and the file being glanced at keeps its own",
      seen.oneSeat === "c" && seen.fileStays === 1, JSON.stringify(seen));
    ok("a glanced file comes back as a glance beside a helper being looked at", seen.cameBack === "file worker", JSON.stringify(seen));
    ok("another file glanced at takes the file's seat and leaves the helper's page",
      seen.afterAnotherFile.files === 1 && seen.afterAnotherFile.pages === "c", JSON.stringify(seen));
    ok("a helper's tab wears its agent's mark, not the terminal's", seen.face?.startsWith("claude:") === true, JSON.stringify(seen));
    ok("a double-click on its tab keeps a helper's page, and a page nobody kept gives its seat to the next",
      seen.kept === "c e", JSON.stringify(seen));
    ok("going from one helper's page to the next leaves the conversation behind them unseen", seen.stillRings === true, JSON.stringify(seen));
    ok("what was read of a parent's helpers goes with the parent's terminal, though a helper's page closes after it",
      seen.held > 0 && seen.parentGone && seen.left.length === 0, JSON.stringify(seen));
    ok("looking at helpers raises no page errors", faults.length === 0, faults.join("\n"));
  } finally { await page.close(); }
}

/* A helper looked at, left for two others and looked at again is the page that was left: the row being read, in a file
 * longer than one read too; the steps opened; a finished helper's report half way down; and that the person stopped it. */
export async function testHelperLookedAtAgain(browser, origin, ok) {
  const { page, faults } = await openWindowTestPage(browser, origin);
  try {
    await foldConversations(page);
    const seen = await page.evaluate(async () => {
      const term = await openTermTab({ placement: "tab" });
      const owner = tabOfTerm(term);
      paneAgents.set(term, "claude");
      const words = "읽던 줄을 잃지 않아야 합니다. ".repeat(12);
      const said = (from, to) => Array.from({ length: to - from }, (_, at) => ({ role: "assistant", text: `${from + at}번째 말입니다. ${words}` }));
      const steps = Array.from({ length: 4 }, (_, at) => ({ role: "tool", text: `ls ${at}`, tool: { name: "Bash", call_id: `c${at}` }, output: "ok" }));
      const files = {
        // Two reads long, the row being read in the second.
        long: (after) => after === 0 ? { next: 1, more: true, turns: said(0, 20) } : { next: 2, turns: after === 1 ? said(20, 40) : [] },
        steps: (after) => ({ next: 1, turns: after === 0 ? [...said(0, 12), ...steps, ...said(12, 24)] : [] }),
        report: (after) => ({ next: 1, turns: after === 0 ? [{ role: "user", text: "보고해 주세요." }, ...steps,
          { role: "assistant", text: Array.from({ length: 30 }, (_, at) => `${at}번째 문단입니다. ${words}`).join("\n\n") }] : [] }),
      };
      window.__ANSWER__.subagent_log = ({ id, after }) => ({ found: true, ...(files[id]?.(after) ?? { next: 1, turns: after === 0 ? said(0, 3) : [] }) });
      const rest = async () => { for (let beat = 0; beat < 4; beat += 1) await window.__PAINTED__(); };
      const look = async (id, state = "running") => {
        await openHelperPage({ term, agent: "claude", worktree: owner.worktree, tab: owner }, { id, name: `helper ${id}`, state });
        // The page is on screen before the next read, a beat later (`HELPER_POLL_MS`).
        await rest();
        await pollHelperPages();
        await rest();
      };
      const others = async () => { await look("one"); await look("two"); };
      const listOf = () => groups.get(currentTab().pane).workerView.__helperPage.turns;
      // The first paragraph under the list's top, and how far under it that stands.
      const at = () => {
        const list = listOf();
        const { top } = list.getBoundingClientRect();
        const node = [...list.querySelectorAll("p")].find((one) => one.getBoundingClientRect().bottom > top);
        return { words: node.textContent.slice(0, 12), under: Math.round(node.getBoundingClientRect().top - top) };
      };
      const read = async (id, state, left) => {
        await look(id, state);
        await left?.();
        await rest();
        const before = at();
        await others();
        await look(id, state);
        return { before, after: at() };
      };
      const seen = {};
      seen.long = await read("long", "running", () => { listOf().scrollTop = listOf().scrollHeight * 0.7; });
      const cap = () => listOf().querySelector(".helper-group-cap");
      seen.steps = await read("steps", "running", async () => {
        cap().click();
        await rest();
        listOf().scrollTop += cap().getBoundingClientRect().top - listOf().getBoundingClientRect().top - 8;
      });
      seen.steps.open = cap().getAttribute("aria-expanded");
      seen.report = await read("report", "done", () => { listOf().scrollTop = 900; });
      seen.report.stands = Boolean(listOf().querySelector(":scope > .helper-report"));
      listOf().scrollTop = 900;
      await rest();
      seen.narrower = { before: at() };
      groups.get(currentTab().pane).workerView.style.maxWidth = "420px";
      await rest();
      seen.narrower.after = at();
      const state = () => groups.get(currentTab().pane).workerView.querySelector(".helper-state .worker-state")?.textContent ?? null;
      await look("stopped");
      currentTab().worker.helper.stopRecord = "stopped_by_person";
      await look("one");
      await look("stopped", "done");
      seen.stopped = { said: state(), want: helperStopRecordWords("stopped_by_person") };
      return seen;
    });
    const same = ({ before, after }) => before.words === after.words && Math.abs(before.under - after.under) <= 2;
    ok("a helper's page looked at again stands at the row its reader left, in a file longer than one read",
      same(seen.long) && Number.parseInt(seen.long.before.words, 10) >= 20, JSON.stringify(seen.long));
    ok("and with the steps its reader opened still open", same(seen.steps) && seen.steps.open === "true", JSON.stringify(seen.steps));
    ok("and where a finished helper's report was being read", same(seen.report) && seen.report.stands && !seen.report.before.words.startsWith("0번째"),
      JSON.stringify(seen.report));
    ok("and a report being read stays on its paragraph when the page grows narrower", same(seen.narrower) && !seen.narrower.before.words.startsWith("0번째"),
      JSON.stringify(seen.narrower));
    ok("and says the person stopped it, once it has ended", seen.stopped.said === seen.stopped.want, JSON.stringify(seen.stopped));
    ok("looking at a helper again raises no page errors", faults.length === 0, faults.join("\n"));
  } finally { await page.close(); }
}

/* A finished helper's page stands its report up once its file is read to the end — never a word said on the way there,
 * also when that last word is taller than the page, and also when the file's last line was cut off half written, which
 * the read never gets past. */
export async function testHelperReportAtTheEnd(browser, origin, ok) {
  const { page, faults } = await openWindowTestPage(browser, origin);
  try {
    await foldConversations(page);
    const seen = await page.evaluate(async () => {
      const term = await openTermTab({ placement: "tab" });
      const owner = tabOfTerm(term);
      paneAgents.set(term, "claude");
      const step = (at) => ({ role: "tool", text: `ls ${at}`, tool: { name: "Bash", call_id: `c${at}` }, output: "ok" });
      const said = (text) => ({ role: "assistant", text });
      let go;
      const gate = new Promise((done) => { go = done; });
      const long = [
        { next: 1, more: true, turns: [{ role: "user", text: "보고해 주세요." }, step(1), said("먼저 앞쪽을 봅니다.")] },
        { next: 2, more: true, turns: [step(2), said("이제 뒤쪽을 봅니다.")] },
        { next: 3, more: false, turns: [step(3), said(["모두 보았습니다.", ...Array.from({ length: 40 }, (_, at) => `${at}번째 문단입니다.`)].join("\n\n"))] },
      ];
      const cut = [
        { next: 1, more: true, turns: [{ role: "user", text: "보고해 주세요." }, step(1), said("보고입니다.")] },
        { next: 1, more: true, turns: [] },
      ];
      window.__ANSWER__.subagent_log = async ({ id, after }) => {
        if (id === "long" && after > 0) await gate;
        return { found: true, ...((id === "long" ? long : cut)[after] ?? { next: after, turns: [] }) };
      };
      const report = () => groups.get(currentTab().pane).workerView.querySelector(".helper-report .helper-said")?.textContent.trim() ?? null;
      const look = (id) => openHelperPage({ term, agent: "claude", worktree: owner.worktree, tab: owner }, { id, name: `helper ${id}`, state: "done" });
      const until = async (stands) => {
        for (let beat = 0; beat < 40 && !stands(); beat += 1) await window.__PAINTED__();
        return report();
      };
      const seen = {};
      await look("long");
      for (let beat = 0; beat < 4; beat += 1) await window.__PAINTED__();
      seen.reading = report();
      seen.shown = groups.get(currentTab().pane).workerView.textContent.includes("먼저 앞쪽을 봅니다.");
      go();
      seen.read = await until(() => report() !== null);
      await look("cut");
      seen.cut = await until(() => report() !== null);
      return seen;
    });
    ok("a finished helper's page says no report while its file is still being read", seen.shown && seen.reading === null, JSON.stringify(seen));
    ok("and stands up its last word once the end is read, though it is taller than the page",
      seen.read?.startsWith("모두 보았습니다.") === true, JSON.stringify(seen).slice(0, 300));
    ok("and its report stands though the file's last line was cut off half written", seen.cut === "보고입니다.", JSON.stringify(seen));
    ok("reading a helper's report raises no page errors", faults.length === 0, faults.join("\n"));
  } finally { await page.close(); }
}

export async function testHelperDoors(browser, origin, ok) {
  await testHelperGlance(browser, origin, ok);
  await testHelperLookedAtAgain(browser, origin, ok);
  await testHelperReportAtTheEnd(browser, origin, ok);
  const { page, faults } = await openWindowTestPage(browser, origin);
  try {
    const seen = await page.evaluate(async () => {
      const seen = {};
      const wait = (ms) => new Promise((done) => setTimeout(done, ms));
      const tell = (name, payload) => {
        for (const handler of window.__LISTENERS__[name] ?? []) handler({ payload });
      };
      const toasts = () => [...document.querySelectorAll(".toasts .toast")].map((node) => node.textContent);
      const visible = (node) => Boolean(node) && !node.hidden && node.getClientRects().length > 0;
      // The inspector may stand collapsed (nothing selected): its button is judged by its own state, not by the layout.
      const standing = (node) => Boolean(node) && !node.hidden;
      const term = await openTermTab({ placement: "tab" });
      const owner = tabOfTerm(term);
      // Before any card is pressed: the page carries neither door. They are made the first time a card wants
      // one, so the page's own element and listener counts are what they were without the doors.
      seen.boot = {
        peek: document.getElementById("peek-chat") === null,
        inspector: document.querySelector(".agent-inspector-chat") === null,
      };
      paneAgents.set(term, "zo");
      tell("hook:agent", { term, state: "working", agent: "zo", session: "s-doors" });
      // The ledger seated a worker in this pane: its task is the card's heading.
      paneLedger.set(term, { run: "run-doors", worker: "w-77", task: "도우미 대화창 구현", taskId: "t-1", ledger: "working", reported: false, failed: false, review: null, closed: null });
      tell("hook:subagent", { term, rows: [
        { id: "h-read", name: "price-research", state: "running", tool_calls: 4 },
        { id: "h-none", name: "quiet-helper", state: "running", tool_calls: 1 },
      ] });
      await window.__PAINTED__();
      window.__ANSWER__.subagent_log = (args) => args.id === "h-read"
        ? { found: true, next: 2, turns: [{ role: "user", text: "Read-only audit. Do not edit files." }, { role: "assistant", text: "reading" }] }
        : { found: false };
      window.__ANSWER__.pane_log = () => ({
        found: true, next: 2, skipped: false, more: false, folded: false, model: "claude-opus-5",
        turns: [{ role: "user", text: "도우미 대화창을 마무리해 줘." }, { role: "assistant", text: "확인했습니다." }],
      });
      const cardOf = (pane, heading) => ({
        pane, agent: "zo", state: "working", ledger: "working", heading, worktree: owner.worktree, project: "", task: heading,
        you: "", said: "", ask: "", ask_prompt: null, approval: null, parent: "", lineage: { depth: 0, root: String(term), parent: null },
        unseen: false, changed_at: 0, at: Date.now(), autonomy: null,
      });
      const press = async (card) => {
        const node = boardCardNode(card, Date.now(), "working", null, null);
        node.click();
        await wait(160);
        return { opened: !document.getElementById("peek-scrim").hidden, door: document.getElementById("peek-chat") };
      };
      const shut = () => {
        if (!document.getElementById("peek-scrim").hidden) document.getElementById("peek-close").click();
      };
      const reset = () => {
        const chat = paneChats.get(term);
        if (chat?.on) void setPaneChat(term, false);
        setActiveTab("board");
      };

      // 1. A card for the pane — the ledger's worker seated in it. The card still opens the look at the pane's
      //    screen; the footer's door opens its conversation.
      openTab({ id: "board", kind: "board" });
      const termCard = cardOf(`term:${term}`, "도우미 대화창 구현");
      const first = await press(termCard);
      seen.term = {
        peeked: first.opened,
        shown: visible(first.door),
        words: first.door?.textContent ?? null,
        want: t("view.conversationTip", "대화로 보기"),
        open: visible(document.getElementById("peek-open")),
      };
      first.door?.click();
      await wait(200);
      seen.term.closed = document.getElementById("peek-scrim").hidden;
      seen.term.chatOn = paneChatOn(term);
      seen.term.tab = activeTabId === owner.id;
      seen.term.pageUp = document.querySelector(`.pane-slot[data-term="${term}"] .pane-chat .helper-turns`) !== null;
      shut();
      reset();
      await wait(80);

      // 2. A card for a helper that left a transcript → the helper's page.
      const helperCard = cardOf(`sub:${term}:h-read`, "price-research");
      const second = await press(helperCard);
      seen.sub = {
        peeked: second.opened,
        shown: visible(second.door),
        words: second.door?.textContent ?? null,
        want: t("session.subagentOpenTranscript", "헬퍼 대화 보기"),
      };
      second.door?.click();
      await wait(240);
      seen.sub.closed = document.getElementById("peek-scrim").hidden;
      seen.sub.page = activeTabId === `helper:${term}:h-read`;
      seen.sub.name = document.querySelector("#worker-view .helper-head .worker-name")?.textContent ?? null;
      seen.sub.brief = document.querySelector("#worker-view .helper-brief") !== null;
      shut();
      reset();
      await wait(80);

      // 3. A helper whose vendor left nothing to read → the parent's pane, and one line saying why.
      const quietCard = cardOf(`sub:${term}:h-none`, "quiet-helper");
      const third = await press(quietCard);
      const before = toasts().length;
      const thirdShown = visible(third.door);
      third.door?.click();
      await wait(240);
      seen.none = {
        shown: thirdShown,
        noPage: !tabs.some((tab) => tab.id === `helper:${term}:h-none`),
        parent: activeTabId === owner.id,
        said: toasts().slice(before),
        want: t("session.subagentNoTranscript", "이 에이전트는 따로 볼 기록을 남기지 않아 부모 에이전트의 화면을 엽니다"),
      };
      shut();
      reset();
      await wait(80);

      // 4. The inspector's button, on the board's own view: the same doors, the same words, and the card that only
      //    the ledger knows says there is no conversation and opens nothing.
      leavePagesForStage();
      openBoard();
      await paintBoardView(boardTab(), { force: true });
      const view = docHost(boardTab().pane, "board");
      const chat = () => view.querySelector(".agent-inspector-chat");
      const entityOf = (card) => ({ type: "agent", card, bucket: "working", facts: { identity: card.heading }, place: null });
      paintAgentInspectorDestinations(view, entityOf(termCard));
      seen.inspectorTerm = { shown: standing(chat()), words: chat()?.textContent ?? null, disabled: chat()?.getAttribute("aria-disabled") ?? null };
      chat()?.click();
      await wait(200);
      seen.inspectorTerm.chatOn = paneChatOn(term) && activeTabId === owner.id;
      reset();
      leavePagesForStage();
      openBoard();
      await paintBoardView(boardTab(), { force: true });
      paintAgentInspectorDestinations(view, entityOf(helperCard));
      seen.inspectorSub = { shown: standing(chat()), words: chat()?.textContent ?? null };
      chat()?.click();
      await wait(240);
      seen.inspectorSub.page = activeTabId === `helper:${term}:h-read`;
      reset();
      leavePagesForStage();
      openBoard();
      await paintBoardView(boardTab(), { force: true });
      const tabsBefore = tabs.length;
      const ledgerOnly = cardOf("worker:w-9", "원장에만 있는 일");
      paintAgentInspectorDestinations(view, entityOf(ledgerOnly));
      seen.ledgerOnly = {
        shown: standing(chat()),
        words: chat()?.textContent ?? null,
        want: t("board.graph.noConversation", "대화 기록 없음 — 원장에만 있는 실행입니다"),
        disabled: chat()?.getAttribute("aria-disabled") ?? null,
        pressable: chat() ? chat().onclick !== null : null,
      };
      chat()?.click();
      await wait(120);
      seen.ledgerOnly.opened = tabs.length !== tabsBefore || paneChatOn(term) || tabs.some((tab) => tab.id.startsWith("helper:") && tab.id !== `helper:${term}:h-read`);
      // A card with no pane we can open, or a lane, has no door at all.
      paneAgents.delete(term);
      paintAgentInspectorDestinations(view, entityOf(termCard));
      seen.noAgent = { shown: standing(chat()) };
      paneAgents.set(term, "zo");
      paintAgentInspectorDestinations(view, entityOf(cardOf("lane:L-1", "a lane")));
      seen.lane = { shown: standing(chat()) };

      // 5. Made once, and worn in the language in force. The look opened over and over leaves one footer door that
      //    answers a press once; the inspector painted over and over leaves one button; and a change of language is
      //    worn by the doors — the look's, the helper's, and the one that takes no press — in the catalog's words.
      let opened = 0;
      const openedBy = typeof openBoardConversation === "function" ? openBoardConversation : null;
      if (openedBy) {
        openBoardConversation = (card) => {
          opened += 1;
          return openedBy(card);
        };
      }
      for (let time = 0; time < 3; time += 1) {
        await press(termCard);
        shut();
      }
      const again = await press(termCard);
      const footDoors = document.querySelectorAll("#peek-chat").length;
      again.door?.click();
      await wait(200);
      shut();
      reset();
      leavePagesForStage();
      openBoard();
      await paintBoardView(boardTab(), { force: true });
      for (let time = 0; time < 3; time += 1) {
        paintAgentInspectorDestinations(view, entityOf(termCard));
        paintAgentInspectorDestinations(view, entityOf(helperCard));
      }
      seen.again = { footDoors, opened, inspectorDoors: view.querySelectorAll(".agent-inspector-chat").length };
      if (openedBy) openBoardConversation = openedBy;
      const wore = locale;
      const worn = async (code) => {
        setLocale(code, { refresh: false, persist: false });
        const looked = await press(termCard);
        const peek = looked.door?.textContent ?? null;
        shut();
        paintAgentInspectorDestinations(view, entityOf(helperCard));
        const sub = chat()?.textContent ?? null;
        paintAgentInspectorDestinations(view, entityOf(ledgerOnly));
        return {
          peek, sub, ledger: chat()?.textContent ?? null, disabled: chat()?.getAttribute("aria-disabled") ?? null,
          wantPeek: t("view.conversationTip", "대화로 보기"),
          wantSub: t("session.subagentOpenTranscript", "헬퍼 대화 보기"),
          wantLedger: t("board.graph.noConversation", "대화 기록 없음 — 원장에만 있는 실행입니다"),
        };
      };
      seen.lang = { ko: await worn("ko") };
      for (const code of ["en", "ja", "zh", "es"]) seen.lang[code] = await worn(code);
      setLocale(wore, { refresh: false, persist: false });
      reset();

      // 6. A pane whose agent can be driven on a wire (the catalog's Claude Code): the door is a look. Its CLI keeps
      //    running — no wire starts and the pane's tab stays — where the title bar's toggle would have handed it over.
      const wired = await openTermTab({ placement: "tab" });
      paneAgents.set(wired, "claude");
      tell("hook:agent", { term: wired, state: "idle", agent: "claude", session: "s-wired" });
      paneSessions.set(wired, { agent: "claude", session: { key: "session_id", id: "s-wired" }, resumable: true });
      let wireStarts = 0;
      window.__ANSWER__.wire_start = (args) => {
        wireStarts += 1;
        return { id: 77, agent: args.agent, protocol: "claude-stream", version: "2.1.280", model: null, session: null };
      };
      setActiveTab("board");
      const fourth = await press(cardOf(`term:${wired}`, "a worker on its wire"));
      const fourthShown = visible(fourth.door);
      fourth.door?.click();
      await wait(260);
      seen.wired = {
        shown: fourthShown,
        chatOn: paneChatOn(wired),
        wireStarts,
        paneStays: tabOfTerm(wired) !== null,
        noWireTab: !tabs.some((tab) => tab.kind === "worker" && tab.worker.wire),
      };
      shut();
      delete window.__ANSWER__.wire_start;

      delete window.__ANSWER__.subagent_log;
      delete window.__ANSWER__.pane_log;
      paneLedger.delete(term);
      tell("hook:subagent", { term, rows: [] });
      tell("term:exited", { term });
      window.__PANES__ = [];
      for (const tab of [...tabs]) dropTab(tab.id);
      for (const at of [...termViews.keys()]) dropTermView(at);
      return seen;
    });
    ok(
      "the page carries neither conversation door until a card wants one — no button in the look's footer and none in the inspector's — so its own element and listener counts stay what they were without the doors",
      seen.boot.peek && seen.boot.inspector,
      JSON.stringify(seen.boot),
    );
    ok(
      "a board card for a pane the ledger seated a worker in still opens the look at its screen, and the look's footer carries 「대화로 보기」 — pressed, the look closes and the pane's tab stands with its conversation up",
      seen.term.peeked && seen.term.open && seen.term.shown && seen.term.words === seen.term.want &&
        seen.term.closed && seen.term.chatOn && seen.term.tab && seen.term.pageUp,
      JSON.stringify(seen.term),
    );
    ok(
      "a board card for a helper that left a transcript carries the helper-conversation door, and pressing it opens the helper's own page — its name in the head, what it was asked in the card",
      seen.sub.peeked && seen.sub.shown && seen.sub.words === seen.sub.want && seen.sub.closed && seen.sub.page &&
        seen.sub.name === "price-research" && seen.sub.brief,
      JSON.stringify(seen.sub),
    );
    ok(
      "a helper whose vendor left nothing to read still has the door, and it falls back the way the sidebar's does — the parent's pane in front, one line saying why, no page made up",
      seen.none.shown && seen.none.noPage && seen.none.parent && seen.none.said.length === 1 && seen.none.said[0].includes(seen.none.want),
      JSON.stringify(seen.none),
    );
    ok(
      "the inspector's own button opens the same doors — a pane's conversation, a helper's page — with the catalog's words for each",
      seen.inspectorTerm.shown && seen.inspectorTerm.words === seen.term.want && seen.inspectorTerm.disabled === "false" && seen.inspectorTerm.chatOn &&
        seen.inspectorSub.shown && seen.inspectorSub.words === seen.sub.want && seen.inspectorSub.page,
      JSON.stringify({ term: seen.inspectorTerm, sub: seen.inspectorSub }),
    );
    ok(
      "a card only the ledger knows says there is no conversation to read here — in the button's own words, taking no press and opening nothing — and a pane with no agent or a lane has no button at all",
      seen.ledgerOnly.shown && seen.ledgerOnly.words === seen.ledgerOnly.want && seen.ledgerOnly.disabled === "true" &&
        seen.ledgerOnly.pressable === false && seen.ledgerOnly.opened === false &&
        seen.noAgent.shown === false && seen.lane.shown === false,
      JSON.stringify({ ledgerOnly: seen.ledgerOnly, noAgent: seen.noAgent, lane: seen.lane }),
    );
    ok(
      "the board's door on a pane that can be driven on a wire is a look — the pane's conversation stands up in its own tab, the pane's CLI is left running, no wire is started",
      seen.wired.shown && seen.wired.chatOn && seen.wired.wireStarts === 0 && seen.wired.paneStays && seen.wired.noWireTab,
      JSON.stringify(seen.wired),
    );
    ok(
      "the doors are made once — the look opened four times leaves one footer door that answers a press once, and the inspector painted over and over leaves one button",
      seen.again.footDoors === 1 && seen.again.opened === 1 && seen.again.inspectorDoors === 1,
      JSON.stringify(seen.again),
    );
    ok(
      "a change of language is worn by the doors in the catalog's words — the look's, the helper's and the one that takes no press — and none is left in the language it was made in",
      Object.entries(seen.lang).every(([code, one]) =>
        one.peek === one.wantPeek && one.sub === one.wantSub && one.ledger === one.wantLedger && one.disabled === "true" &&
        (code === "ko" || (one.peek !== seen.lang.ko.peek && one.sub !== seen.lang.ko.sub && one.ledger !== seen.lang.ko.ledger))),
      JSON.stringify(seen.lang),
    );
    ok("the board's doors raised no page errors", faults.length === 0, faults.join("\n"));
  } finally {
    await page.close();
  }
}

if (import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const { files, origin } = await createWindowServer();
  const browser = await chromium.launch({ headless: true });
  let failed = 0;
  try {
    await testHelperDoors(browser, origin, (name, pass, details = "") => {
      console.log(`${pass ? "PASS" : "FAIL"} ${name}${!pass ? `\n  ${details}` : ""}`);
      if (!pass) failed += 1;
    });
  } finally {
    await browser.close();
    files.close();
  }
  if (failed) process.exitCode = 1;
}
