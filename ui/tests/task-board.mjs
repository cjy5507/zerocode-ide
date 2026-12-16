import { mkdir } from "node:fs/promises";
import { pathToFileURL } from "node:url";
import { resolve } from "node:path";
import { chromium, createWindowServer, openWindowTestPage } from "./window-boot.mjs";

// A self-contained fixture also used for screenshots of the real window UI.
export function taskBoardFixture() {
  const now = Date.now();
  const card = (pane, heading, state, extra = {}) => ({
    pane, heading, state, agent: "codex", project: "/repos/zerocode",
    worktree: "main", task: "", ask: "", said: "", you: "", parent: "",
    ledger: "", at: now - 30_000, changed_at: now - 180_000, unseen: true, ...extra,
  });
  window.__COLUMNS__ = [
    { bucket: "attention", cards: [card("term:101", "로그인 개선", "needs-attention", {
      agent: "claude", ask: "세션 유지 방식을 선택해 주세요.",
      ask_prompt: { questions: [{ question: "세션 유지 방식을 선택해 주세요.", multi_select: false,
        options: [{ label: "기존 방식 유지", description: "기존 설정을 사용합니다." },
          { label: "자동 연장", description: "활동 중에는 세션을 유지합니다." }] }] },
    })] },
    { bucket: "working", cards: [
      card("term:102", "SQL 응답 속도 개선", "working", {
        project: "/repos/acme", you: "느린 쿼리의 원인을 분석하고 응답 시간을 줄여줘.",
        said: "병목 쿼리 2개를 확인했고 인덱스를 수정하고 있어요.",
      }),
      card("sub:102:bench", "수정 전후 성능 비교", "working", {
        project: "/repos/acme", parent: "term:102", agent: "claude", at: 0,
      }),
      card("term:103", "에이전트 보드 개선", "working", {
        said: "작업별 배치를 적용했고 작은 창에서도 읽기 쉬운지 확인하고 있어요.",
      }),
    ] },
    { bucket: "done", cards: [card("term:104", "관리자 화면 구현", "done", {
      project: "/repos/lotto", said: "관리자 화면 구현 결과를 확인해 주세요.",
    })] },
    { bucket: "idle", cards: [card("term:105", "이전 작업", "idle")] },
  ];
  /* The finished task's pane, as `pane_agents` answers for it, and its worker
   * row as the board's beat hands it over: the row lands on that pane's card,
   * carrying its task's cost laid on from the window's cost book (t-9470). */
  window.__PANES__ = [{ term: 104, agent: "codex", state: "done", ledger: "active" }];
  window.__LEDGER__ = [{
    run: "run-board", worker: "w-104", agent: "codex", state: "working", ledger: "active",
    hearing: "heard", hearing_at: now - 60_000, checkout: "", task: "관리자 화면 구현", task_id: "t-104",
    reported: true, dispatch_id: "dp-104", dispatch_started_ms: now - 3_600_000, retry_of: null,
    review: { verified: false, merged: false, deployed: false, written: false }, progress: { stage: "report_only" },
    term: 104, at: now - 3_600_000, model: "gpt-6-astra", effort: "max", pane: "%4", asking: false,
    wall: null, quiet_at: null, pane_missing_since_ms: null,
    cost: {
      attempts: 2, wallMs: 3 * 3_600_000 + 12 * 60_000,
      generation: { sessionsKnown: 2, sessionsLinked: 2, inputTokens: 40_000, outputTokens: 60_000,
        cacheReadTokens: 1_100_000, cacheWriteTokens: 100_000, usd: 4.2, usdReason: null },
      jev: { requests: 7, stampedSeats: 4, unstampedSeats: 23, inputTokens: null },
    },
    /* What the writing lint counted in the summary its worker handed in (t-32786), laid on by the same beat. */
    writing: { lang: "ko", sentences: 6, avg_len: 61, longest: 77, limit: 60, long_sentences: 4, words: 10, patterns: 13,
      hits: [{ kind: "word", find: "박자", plain: "주기", count: 2 },
        { kind: "pattern", find: "~하는 것이다", plain: "서술어로 바로 끝낸다 (~한다)", count: 2 }], cut: false },
  }];
  paneActivities.set("term:102", [{ at: now - 30_000, activity: { verb: "edit", target: "db/queries.sql", phase: "started" } }]);
  paneActivities.set("term:103", [{ at: now - 15_000, activity: { verb: "bash", target: "npm run test:window", phase: "started" } }]);
  paneModels.set(102, "gpt-6-astra");
  agentBoardMode = "tasks";
  // Exercise the complete conversation list, which opens from History in every project.
  boardNowTab = "history";
  boardNowChoice.agentsOpen = true;
  taskBoardFilter = "all";
  agentGraphSelectedKey = null;
  boardQuery = "";
  boardBroken = false;
  openBoard();
}

export async function testTaskBoard(browser, origin, ok) {
  const { page, faults } = await openWindowTestPage(browser, origin);
  try {
    await page.evaluate(taskBoardFixture);
    await page.waitForSelector(".task-board-row");
    const read = await page.evaluate(() => {
      const view = document.querySelector("#board-view");
      const tasks = taskBoardModels.get(view);
      const sql = tasks.groups.find((group) => group.title === "SQL 응답 속도 개선");
      return { count: tasks.groups.length, members: sql.members.length,
        head: view.querySelector(".board-title").textContent,
        graphHidden: view.querySelector(".agent-graph-surface").hidden,
        sections: [...view.querySelectorAll("[data-task-section]")].map((node) => node.dataset.taskSection),
        historyOpen: view.querySelector('details[data-task-section="idle"]').open,
        current: sql.activity,
        noInventedCompletion: !view.querySelector('[data-task-section="done"]').textContent.includes("검증 완료"),
        noPreview: !view.querySelector(".board-card-screen"),
      };
    });
    ok("task view is the default, groups helpers, and separates attention, work, endings and history",
      read.count === 5 && read.members === 2 && read.head === "작업 상황판" && read.graphHidden &&
      read.sections.join() === "attention,working,done,idle" && read.historyOpen &&
      read.current.includes("queries.sql") && read.noInventedCompletion && read.noPreview, JSON.stringify(read));

    const grouping = await page.evaluate(() => {
      const base = { pane: "term:1", heading: "터미널 1", you: "요청에서 작업 이름을 읽는다", task: "",
        project: "/repos/one", worktree: "main", state: "working", at: 0, parent: "" };
      const cards = [base, { ...base, pane: "term:2" },
        { ...base, pane: "term:3", task: "same dispatch" },
        { ...base, pane: "term:4", task: "same dispatch" },
        { ...base, pane: "term:5", parent: "term:1", task: "a separate dispatch" },
        { ...base, pane: "term:6", parent: "term:7" }, { ...base, pane: "term:7", parent: "term:6" },
        { ...base, pane: "term:0", parent: "term:6" },
        { ...base, pane: "term:8", task: "same dispatch" },
        { ...base, pane: "term:9", task: "same dispatch", project: "/repos/two" },
        { ...base, pane: "term:10", parent: "term:missing" }];
      const places = new Map(cards.map((card) => [card.pane, { checkout: card.project,
        taskId: ["term:3", "term:4", "term:8", "term:9"].includes(card.pane) ? "t-same" : "",
        run: card.pane === "term:8" ? "run-2" : card.pane === "term:9" ? "run-3" : "run-1" }]));
      const model = agentGraphModel([{ bucket: "working", cards }], places, new Map(), Date.now(), null, []);
      const groups = taskBoardModel(model).groups;
      // A finished parent never hides its working child.
      const child = { ...base, pane: "sub:1:live", parent: "term:1" };
      const live = taskBoardModel(agentGraphModel([
        { bucket: "done", cards: [{ ...base, state: "done" }] },
        { bucket: "working", cards: [child] },
      ], places, new Map(), Date.now(), null, [])).groups[0];
      return { count: groups.length, title: taskBoardTitle(base),
        dispatch: groups.filter((group) => group.title === "same dispatch")
          .map((group) => group.members.length).sort().join(),
        live: live.bucket, liveMembers: live.members.length };
    });
    ok("grouping requires real lineage or a scoped dispatch; handles cycles and live children of ended parents",
      grouping.count === 8 && grouping.dispatch === "1,1,2" && grouping.live === "working" &&
      grouping.liveMembers === 2 && grouping.title === "요청에서 작업 이름을 읽는다", JSON.stringify(grouping));

    /* ---- 과업이 든 비용 (t-9470): 끝난 과업의 카드에 한 줄, 움직이는 과업에는 없다 ---- */
    const readCost = () => page.evaluate(() => [...document.querySelectorAll("#board-view .task-board-row")].map((row) => {
      const line = row.querySelector(".task-board-cost");
      return { title: row.querySelector(".task-board-title").textContent,
        cost: line && !line.hidden ? line.textContent : "", tip: line?.dataset.tip ?? "" };
    }));
    const costs = await readCost();
    const finished = costs.find((row) => row.title === "관리자 화면 구현");
    ok("a finished task's card says what it cost, from the worker row the board's beat laid it on",
      finished?.cost === "시도 2 · 3시간 12분(대기 포함) · 생성 1.3M 토큰 · $4.20 · Jev 요청 7" &&
      finished.tip.includes("시도별 기록된 세션의 합 · 이은 세션 2/2") && finished.tip.includes("API 환산가"),
      JSON.stringify(costs));
    ok("a task still moving carries no cost line",
      costs.filter((row) => row.title !== "관리자 화면 구현").every((row) => row.cost === ""), JSON.stringify(costs));
    const incomplete = await page.evaluate(() => taskCostWords({
      attempts: 1, wallMs: 1000,
      generation: { historyComplete: false, sessionsKnown: 1, sessionsLinked: 1, inputTokens: 100,
        outputTokens: 10, cacheReadTokens: 0, cacheWriteTokens: 0, usd: null, usdReason: "incomplete_session_history" },
      jev: { requests: 0, stampedSeats: 7, unstampedSeats: 24, inputTokens: 0 },
    }));
    ok("an incomplete session history is named instead of presenting a complete bill",
      incomplete.text.includes("$— 과거 세션 이력이 완전하지 않음") && incomplete.tip.includes("과거 세션 이력이 완전하지 않음"),
      JSON.stringify(incomplete));
    const invalid = await page.evaluate(() => taskCostWords({
      attempts: 1, wallMs: 1000,
      generation: { historyComplete: true, sessionsKnown: 1, sessionsLinked: 0, inputTokens: 0,
        outputTokens: 0, cacheReadTokens: 0, cacheWriteTokens: 0, usd: null, usdReason: "invalid_usage" },
      jev: { requests: 0, stampedSeats: 7, unstampedSeats: 24, inputTokens: 0 },
    }));
    ok("invalid usage explains the unknown price instead of showing a zero bill",
      invalid.text.includes("$— 사용량 수치를 검증할 수 없음") && !invalid.text.includes("$0.00"), JSON.stringify(invalid));
    const completion = await page.evaluate(() => taskCostWords({
      attempts: 1, wallMs: 60_000, completionWallMs: 180_000,
    }));
    ok("verified landing time includes review waiting, while an older record stays explicitly unknown",
      completion.tip.includes("첫 시도부터 검증·반영 확인까지 3분")
        && incomplete.tip.includes("검증·반영 완료 시간 미기록")
        && completion.text.includes("1분(대기 포함)"), JSON.stringify(completion));

    const costWrites = await page.evaluate(async () => {
      const view = document.querySelector("#board-view");
      const where = (record) => (record.target.nodeType === 1 ? record.target : record.target.parentElement);
      const seen = [];
      const watch = new MutationObserver((batch) => seen.push(...batch));
      // A paint reads the ledger rows through the one shared read; one already
      // in flight answers with the rows it left with.
      const settled = async () => {
        while (ledgerAgentsPending) await ledgerAgentsPending.catch(() => {});
        await paintBoardView();
        await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
        seen.push(...watch.takeRecords());
        const onCost = seen.filter((record) => where(record)?.classList?.contains("task-board-cost")).length;
        seen.length = 0;
        return onCost;
      };
      await settled();
      watch.observe(view, { subtree: true, childList: true, attributes: true, characterData: true });
      const quiet = await settled();
      const row = window.__LEDGER__[0];
      window.__LEDGER__ = [{ ...row, cost: { ...row.cost, generation: { ...row.cost.generation, usd: null,
        usdReason: "unscanned" } } }];
      const moved = await settled();
      watch.disconnect();
      const line = view.querySelector(".task-board-row .task-board-cost:not([hidden])");
      const text = line?.textContent ?? "";
      window.__LEDGER__ = [row];
      await settled();
      return { quiet, moved, text };
    });
    ok("a quiet repaint leaves the cost line alone, and a cost that moved rewrites it",
      costWrites.quiet === 0 && costWrites.moved > 0 &&
      costWrites.text.includes("$— 끝난 뒤 읽은 사용량 스캔 없음 — 통계에서 읽으면 채워짐"), JSON.stringify(costWrites));

    /* ---- 글 점검 (t-32786): 끝난 과업의 카드에 한 줄 — 비용 줄과 같은 길, 거절 없이 ---- */
    const readWriting = () => page.evaluate(() => [...document.querySelectorAll("#board-view .task-board-row")].map((row) => {
      const line = row.querySelector(".task-board-writing");
      return { title: row.querySelector(".task-board-title").textContent,
        text: line && !line.hidden ? line.textContent : "", tip: line?.dataset.tip ?? "" };
    }));
    const writings = await readWriting();
    const finishedWriting = writings.find((row) => row.title === "관리자 화면 구현");
    ok("a finished task's card says what the writing lint counted in its worker's summary, from the worker row the board's beat laid it on — and a task still moving carries none",
      finishedWriting?.text === "글 점검 · 문장 평균 61자 · 긴 문장 4 · 바꿀 말 10 · 직역투 13" &&
      finishedWriting.tip.includes("6문장") && finishedWriting.tip.includes("‘박자’ → 주기 ×2") &&
      writings.filter((row) => row.title !== "관리자 화면 구현").every((row) => row.text === "" && row.tip === ""),
      JSON.stringify(writings));
    const writingWrites = await page.evaluate(async () => {
      const view = document.querySelector("#board-view");
      const where = (record) => (record.target.nodeType === 1 ? record.target : record.target.parentElement);
      const seen = [];
      const watch = new MutationObserver((batch) => seen.push(...batch));
      const settled = async () => {
        while (ledgerAgentsPending) await ledgerAgentsPending.catch(() => {});
        await paintBoardView();
        await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
        seen.push(...watch.takeRecords());
        const onLine = seen.filter((record) => where(record)?.classList?.contains("task-board-writing")).length;
        seen.length = 0;
        return onLine;
      };
      await settled();
      watch.observe(view, { subtree: true, childList: true, attributes: true, characterData: true });
      const quiet = await settled();
      const row = window.__LEDGER__[0];
      window.__LEDGER__ = [{ ...row, writing: { ...row.writing, words: row.writing.words + 5 } }];
      const moved = await settled();
      watch.disconnect();
      const text = view.querySelector(".task-board-row .task-board-writing:not([hidden])")?.textContent ?? "";
      window.__LEDGER__ = [row];
      await settled();
      return { quiet, moved, text };
    });
    ok("a quiet repaint leaves the writing line alone, and a count that moved rewrites it",
      writingWrites.quiet === 0 && writingWrites.moved > 0 && writingWrites.text.includes("바꿀 말 15"),
      JSON.stringify(writingWrites));

    await page.click('[data-task-filter="attention"]');
    ok("attention filter shows the actionable task", await page.locator(".task-board-row").count() === 1);
    await page.click(".task-board-action");
    await page.waitForSelector(".board-ask-field");
    await page.fill(".board-ask-field", "작성 중인 답변");
    const steady = await page.evaluate(async () => {
      const view = document.querySelector("#board-view");
      const row = view.querySelector(".task-board-row");
      const input = view.querySelector(".board-ask-field");
      const working = window.__COLUMNS__.find((column) => column.bucket === "working").cards[0];
      working.said = "다른 에이전트의 활동이 갱신됐어요.";
      window.__COLUMNS__[0].cards[0].at -= 120_000;
      await paintBoardView();
      return { same: row === view.querySelector(".task-board-row"),
        inputSame: input === view.querySelector(".board-ask-field"),
        value: view.querySelector(".board-ask-field").value,
        focused: document.activeElement === input };
    });
    ok("unrelated live updates preserve the task row and an in-progress answer with focus",
      steady.same && steady.inputSame && steady.value === "작성 중인 답변" && steady.focused, JSON.stringify(steady));
    await page.click(".agent-inspector-close");
    await page.click('[data-task-filter="all"]');
    await page.fill(".board-query", "성능 비교");
    await page.waitForFunction(() => document.querySelectorAll(".task-board-row").length === 1);
    ok("searching a helper keeps its complete task context", await page.locator(".task-board-title").textContent() === "SQL 응답 속도 개선");
    await page.fill(".board-query", "");
    await page.waitForFunction(() => document.querySelectorAll(".task-board-row").length === 5);
    // A short history stands open until the person folds it; a fold is theirs to keep.
    await page.click('details[data-task-section="idle"] > summary');
    await page.waitForFunction(() => !document.querySelector('details[data-task-section="idle"]').open);
    await page.fill(".board-query", "이전 작업");
    await page.waitForFunction(() => document.querySelector('details[data-task-section="idle"]')?.open);
    await page.fill(".board-query", "");
    await page.waitForFunction(() => document.querySelectorAll(".task-board-row").length === 5);
    ok("search expands history without overwriting the person's collapsed preference",
      await page.locator('details[data-task-section="idle"]').evaluate((node) => !node.open));

    /* ---- 끝난 작업은 끝났다고 보인다 (t-10993) ----
     * 워커가 worker_done(ok)을 보내고 판이 은퇴하면 원장은 워커를 released로 적는다.
     * 체크아웃이 남은 동안 원장은 그 행을 `settled`로 들고 오고(판 없음), Rust의 칸
     * 규칙은 은퇴한 워커의 카드를 끝남 칸에 세운다(`zerocode_core::board`, Rust에서
     * 시험됨 — 여기서는 그 답을 그대로 준다). 과업 카드는 그 칸에서 원장의 단계
     * 낱말을 말하고, 코디가 적으면 다음 읽기에 그 낱말로 옮긴다. 데스크의 워커
     * 명부는 아직 소환 중인 워커만 세고, 그 가운데서도 이 프로젝트의 데스크에 선 런의
     * 워커만 센다 — 다른 프로젝트의 워커는 그 프로젝트의 판에 선다(빌드 카드 계획 §8). */
    const finishedWork = await page.evaluate(async () => {
      const view = document.querySelector("#board-view");
      const now = Date.now();
      const checkout = "/repos/zerocode-t-9471";
      const finished = (review, extra = {}) => ({
        run: "run-board", worker: "w-10923", agent: "claude", state: "waiting", ledger: "released",
        hearing: "gone", hearing_at: now - 3_600_000, checkout, task: "H6 코디 우편 분류 좌석",
        task_id: "t-9471", reported: true, failed: false, settled: true, session: "s-finished",
        dispatch_id: "dp-10924", dispatch_started_ms: now - 3_600_000, retry_of: null,
        review: { verified: false, merged: false, deployed: false, written: false, ...review },
        term: null, at: now - 14 * 60_000, model: "opus", effort: "high", pane: "%5", asking: false,
        wall: null, quiet_at: null, pane_missing_since_ms: null, cost: null, ...extra,
      });
      const summoned = {
        ...finished({}), worker: "w-10994", task: "끝난 작업 표시", task_id: "t-10993",
        reported: false, settled: false, session: null, dispatch_id: "dp-10995", state: "working",
        ledger: "active", hearing: "pending", checkout: "/repos/zerocode-t-10993", pane: "%7",
      };
      const heldDesk = window.__ANSWER__.board_desk;
      // This project's desk holds the board's run alone.
      window.__ANSWER__.board_desk = () => ({ runs: [{ run: "run-board" }] });
      window.__PANES__ = [];
      window.__COLUMNS__ = [
        { bucket: "working", cards: [{ pane: "worker:w-10994", heading: "끝난 작업 표시", state: "working",
          agent: "claude", project: "/repos/zerocode", worktree: "t-10993", task: "", ask: "", said: "",
          you: "", parent: "", ledger: "active", at: now - 60_000, changed_at: now - 60_000, unseen: true }] },
        { bucket: "done", cards: [{ pane: "worker:w-10923", heading: "H6 코디 우편 분류 좌석", state: "waiting",
          agent: "claude", project: "/repos/zerocode", worktree: "t-9471", task: "", ask: "", said: "",
          you: "", parent: "", ledger: "released", at: now - 14 * 60_000, changed_at: now - 14 * 60_000,
          unseen: true }] },
      ];
      const read = async (row) => {
        window.__LEDGER__ = [row, summoned];
        while (ledgerAgentsPending) await ledgerAgentsPending.catch(() => {});
        await paintBoardView(boardTab(), { force: true });
        const card = [...view.querySelectorAll(".task-board-row")]
          .find((one) => one.querySelector(".task-board-title")?.textContent === "H6 코디 우편 분류 좌석");
        return {
          section: card?.closest("[data-task-section]")?.dataset.taskSection ?? null,
          word: card?.querySelector(".task-board-state-word")?.textContent ?? null,
        };
      };
      const seen = {
        awaiting: await read(finished({}, { progress: { stage: "report_only" } })),
        verified: await read(finished({ verified: true }, { progress: { stage: "verified" } })),
        merged: await read(finished({ verified: true, merged: true }, { progress: { stage: "merged" } })),
        failed: await read(finished({}, { failed: true, progress: { stage: "failed" } })),
        claimed: await read(finished({ claimed_merged: true }, { progress: { stage: "report_only", claimed: "merged" } })),
      };
      // A worker summoned for another project's run, beside this project's own.
      window.__LEDGER__ = [...window.__LEDGER__, { ...summoned, run: "run-elsewhere", worker: "w-20001", checkout: "/repos/other-t-1" }];
      refreshDeskLedger();
      for (let tries = 0; tries < 40 && deskLedgerAsking; tries += 1) {
        await new Promise((done) => setTimeout(done, 25));
      }
      seen.roster = deskAgents.map((row) => row.worker);
      seen.words = {
        awaiting: t("board.awaitingReview", "검증 대기"), verified: t("board.verified", "검증됨"),
        merged: t("board.merged", "병합됨"), failed: t("board.desk.stageFailed", "실패"),
        claimed: t("board.claimedMerged", "병합됐다 함"),
      };
      if (heldDesk) window.__ANSWER__.board_desk = heldDesk;
      else delete window.__ANSWER__.board_desk;
      return seen;
    });
    ok("a finished worker's task stands among the endings saying it awaits review, and moves when the coordinator writes",
      ["awaiting", "verified", "merged", "failed"].every((stage) =>
        finishedWork[stage].section === "done" && finishedWork[stage].word === finishedWork.words[stage]),
      JSON.stringify(finishedWork));
    ok("a worker's own claim never moves the card to a coordinator's word (t-6815)",
      finishedWork.claimed.word === finishedWork.words.claimed, JSON.stringify(finishedWork.claimed));
    ok("the desk's roster counts this project's workers still summoned — not the finished work kept for its checkout, nor another project's worker",
      JSON.stringify(finishedWork.roster) === JSON.stringify(["w-10994"]), JSON.stringify(finishedWork.roster));

    // Screenshots tell the example's story, without the mutations used above.
    await page.evaluate(taskBoardFixture);
    await page.waitForFunction(() => document.querySelector(".task-board-message-text") !== null &&
      document.querySelector(".task-board-surface").textContent.includes("병목 쿼리 2개"));
    await mkdir("output/playwright/task-board", { recursive: true });
    for (const width of [1440, 900, 560, 360]) {
      await page.setViewportSize({ width, height: 1000 });
      await page.evaluate(() => {
        const view = document.querySelector("#board-view");
        view.style.position = "fixed"; view.style.inset = "0"; view.style.width = "100vw";
        view.style.zIndex = "100"; view.style.height = "100vh";
      });
      await page.screenshot({ path: `output/playwright/task-board/dark-${width}.png` });
      const size = await page.evaluate(() => {
        const surface = document.querySelector(".task-board-surface");
        const heading = document.querySelector(".agent-graph-head");
        return { width: surface.clientWidth, scroll: surface.scrollWidth, head: heading.clientWidth, headScroll: heading.scrollWidth };
      });
      ok(`task view has no horizontal overflow at ${width}px`, size.scroll <= size.width + 1 && size.headScroll <= size.head + 1, JSON.stringify(size));
    }
    await page.setViewportSize({ width: 1440, height: 1000 });
    await page.evaluate(() => applyTheme("light"));
    await page.screenshot({ path: "output/playwright/task-board/light-1440.png" });
    await page.click('[data-board-mode="graph"]');
    // The agents the standing picture draws: the orbit's planets, or the cards'
    // nodes — the folded card picture draws nothing while the orbit shows (t-9532).
    ok("the relations view remains available", await page.locator(".agent-graph-surface").isVisible() && await page.evaluate(() => {
      const view = document.getElementById("board-view");
      return view.querySelectorAll(agentOrbitShowing(view)
        ? '.agent-orbit [data-orbit-key^="agent:"]' : ".agent-graph-node.is-agent").length;
    }) > 0);
    await page.click('[data-board-mode="tasks"]');
    ok("returning to tasks preserves the task list", await page.locator(".task-board-row").count() === 5);
    ok("task board raises no browser errors", faults.length === 0, faults.join("\n"));
  } finally {
    await page.close();
  }
  await testTaskBoardWide(browser, origin, ok);
}

/* The board as the person sees it in a 1120×680 panel: the view fills that box, so its own
 * container (not the window) is what the narrow and wide rules ask. */
async function openBoardPanel(browser, origin, width = 1120) {
  const { page, faults } = await openWindowTestPage(browser, origin);
  await page.setViewportSize({ width, height: 680 });
  await page.evaluate(taskBoardFixture);
  await page.waitForSelector(".task-board-row");
  await page.evaluate((box) => {
    const view = document.querySelector("#board-view");
    Object.assign(view.style, { position: "fixed", inset: "0", width: `${box}px`, height: "680px", zIndex: "100" });
  }, width);
  // The board sizes itself at its next paint, as it does when the window is resized.
  await page.evaluate(() => paintBoardView(boardTab(), { force: true }));
  await boardWidth(page, width);
  return { page, faults };
}

// Wait for the panel to have its width and two animation frames, so the container rules have run.
async function boardWidth(page, width) {
  await page.waitForFunction((box) => document.querySelector("#board-view").clientWidth === box, width);
  await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
}

async function testTaskBoardWide(browser, origin, ok) {
  const { page, faults } = await openBoardPanel(browser, origin);
  try {
    const wide = await page.evaluate(() => {
      const view = document.querySelector("#board-view");
      const surface = view.querySelector(".task-board-surface").getBoundingClientRect();
      const titles = [...view.querySelectorAll(".task-board-title")].map((node) => {
        const box = node.getBoundingClientRect();
        return { text: node.textContent, top: box.top, bottom: box.bottom, clipped: node.scrollHeight > node.clientHeight + 1 };
      });
      const row = view.querySelector('[data-task-key] ');
      const inspector = view.querySelector(".agent-inspector");
      const visible = (node) => node.checkVisibility() && node.getBoundingClientRect().width > 0;
      return { titles, surfaceTop: surface.top, rowHeights: [...view.querySelectorAll(".task-board-row")].map((node) => node.getBoundingClientRect().height),
        chips: [...view.querySelectorAll(".task-board-filter")].filter(visible).map((node) => node.textContent),
        open: view.classList.contains("is-inspector-open"),
        aria: inspector.getAttribute("aria-expanded"),
        inspector: visible(inspector) ? inspector.getBoundingClientRect().width : 0,
        questions: [...view.querySelectorAll(".agent-inspector .board-ask-question")].filter(visible).length,
        acked: acknowledgedPanes.has("term:101"),
        members: (() => { const sql = [...view.querySelectorAll(".task-board-row")].find((node) => node.querySelector(".task-board-title").textContent.startsWith("SQL"));
          const a = sql.querySelector(".task-board-title").getBoundingClientRect(), b = sql.querySelector(".task-board-members").getBoundingClientRect();
          return { right: b.left >= a.right - 1, sameBand: b.top < a.bottom }; })(),
        single: (() => { const one = [...view.querySelectorAll(".task-board-row")].find((node) => node.querySelector(".task-board-title").textContent.startsWith("에이전트 보드"));
          return one.querySelector(".task-board-members").checkVisibility() && one.querySelector(".task-board-members").textContent.includes("Codex"); })(),
        idleOpen: view.querySelector('details[data-task-section="idle"]').open,
        sectionHeadsHidden: [...view.querySelectorAll("h3.task-board-section-head")].every((node) => node.getBoundingClientRect().width <= 1),
        scroll: view.querySelector(".task-board-surface").scrollWidth <= view.querySelector(".task-board-surface").clientWidth + 1 };
    });
    ok("a 1120×680 board lists all five task titles whole, one calm row each, with the inspector closed",
      wide.titles.length === 5 && wide.titles.every((one) => one.top >= wide.surfaceTop && one.bottom <= 680 && !one.clipped)
        && wide.rowHeights.every((height) => height < 140) && wide.single && wide.members.right && wide.idleOpen && wide.sectionHeadsHidden && wide.scroll,
      JSON.stringify(wide));
    // The model on a single-agent row and the head count on a team row stay on the row, not behind a tooltip.
    await page.evaluate(async () => {
      paneModels.set(101, "sonnet-test");
      paneModels.set(103, "model-card-test");
      await paintBoardView(boardTab(), { force: true });
    });
    const who = await page.evaluate(() => Object.fromEntries([...document.querySelectorAll("#board-view .task-board-row")].map((node) => {
      const word = node.querySelector(".task-board-who");
      const box = word.getBoundingClientRect();
      return [node.querySelector(".task-board-title").textContent,
        { text: word.textContent, shown: word.checkVisibility() && box.width > 0, inside: box.right <= node.getBoundingClientRect().right + 1 }];
    })));
    ok("a single row shows its own model and a team row its participant count",
      who["로그인 개선"].text === "sonnet-test" && who["로그인 개선"].shown && who["로그인 개선"].inside
        && who["에이전트 보드 개선"].text === "model-card-test" && who["에이전트 보드 개선"].shown
        && /2/.test(who["SQL 응답 속도 개선"].text) && who["SQL 응답 속도 개선"].shown && who["SQL 응답 속도 개선"].inside,
      JSON.stringify(who));
    ok("empty inactive state chips are not drawn",
      wide.chips.length === 5 && !wide.chips.some((text) => text.startsWith("일시 정지")), JSON.stringify(wide.chips));
    ok("a wide board starts with the inspector closed: nothing open, no panel, no read mark, no question drawn",
      !wide.open && wide.aria === "false" && wide.inspector === 0 && !wide.acked && wide.questions === 0, JSON.stringify(wide));

    // Escape from a non-edit control inside the panel closes it, and the toggle agrees with the one open state.
    const state = () => page.evaluate(() => {
      const view = document.querySelector("#board-view");
      const inspector = view.querySelector(".agent-inspector");
      return { open: view.classList.contains("is-inspector-open"), aria: inspector.getAttribute("aria-expanded"),
        toggle: view.querySelector(".agent-inspector-toggle").getAttribute("aria-expanded"), shown: inspector.checkVisibility() };
    });

    // Opening is the person's: the row's own 확인하기 button, reached and pressed from the keyboard.
    await page.focus(".task-board-row.is-attention .task-board-action");
    await page.keyboard.press("Enter");
    await page.waitForFunction(() => document.querySelector("#board-view").classList.contains("is-inspector-open"));
    const opened = await state();
    ok("Enter on 확인하기 opens the inspector with aria-expanded true", opened.open && opened.aria === "true" && opened.toggle === "true" && opened.shown, JSON.stringify(opened));

    const typed = await (async () => {
      await page.fill(".agent-inspector .board-ask-field", "작성 중인 답");
      await page.evaluate(() => document.querySelector(".agent-inspector .board-ask-field").setSelectionRange(3, 3));
      return page.evaluate(async () => {
        const view = document.querySelector("#board-view");
        const input = view.querySelector(".agent-inspector .board-ask-field");
        window.__COLUMNS__[1].cards[0].said = "다른 활동이 갱신됐어요.";
        window.__COLUMNS__[0].cards[0].at -= 120_000;
        await paintBoardView();
        const again = view.querySelector(".agent-inspector .board-ask-field");
        return { same: input === again, value: again.value, focused: document.activeElement === again, caret: again.selectionStart,
          name: again.getAttribute("aria-label"), hidden: view.querySelector(".agent-inspector .board-ask-question")?.checkVisibility() };
      });
    })();
    ok("the opened answer form keeps its node, draft, caret and focus through a repaint, and the input keeps its question as its name",
      typed.same && typed.value === "작성 중인 답" && typed.focused && typed.caret === 3 && typed.name === "세션 유지 방식을 선택해 주세요.", JSON.stringify(typed));

    await page.focus(".agent-inspector-close");
    await page.keyboard.press("Escape");
    await page.waitForFunction(() => !document.querySelector("#board-view").classList.contains("is-inspector-open"));
    const escaped = await state();
    ok("Escape inside the side panel closes it, with aria and the toggle in step",
      !escaped.open && escaped.aria === "false" && escaped.toggle === "false" && !escaped.shown, JSON.stringify(escaped));
    await page.evaluate(async () => { await paintBoardView(); });
    const stays = await state();
    await boardWidth(page, 1120);
    await page.evaluate(() => { document.querySelector("#board-view").style.width = "560px"; });
    await boardWidth(page, 560);
    await page.evaluate(() => { document.querySelector("#board-view").style.width = "1120px"; });
    await boardWidth(page, 1120);
    const restored = await state();
    ok("a closed inspector stays closed through a repaint and a narrow-and-back resize",
      !stays.open && !stays.shown && !restored.open && !restored.shown, JSON.stringify({ stays, restored }));

    // A row that needs no answer opens the same way: a real Enter on its main button, nothing stealing the key.
    await page.focus(".task-board-row.is-working .task-board-main");
    await page.keyboard.press("Enter");
    await page.waitForFunction(() => document.querySelector("#board-view").classList.contains("is-inspector-open"));
    const reopened = await state();
    ok("Enter on a working row opens the inspector with aria-expanded true", reopened.open && reopened.aria === "true" && reopened.toggle === "true" && reopened.shown, JSON.stringify(reopened));
    await page.evaluate(async () => { await paintBoardView(); });
    const picked = await page.evaluate(() => document.querySelector("#board-view .task-board-row.is-selected .task-board-title").textContent);
    ok("a row the person picked stays selected through a repaint", picked === "SQL 응답 속도 개선", picked);
    await page.click('details[data-task-section="idle"] > summary');
    await page.evaluate(async () => { await paintBoardView(); });
    ok("a history fold the person made stays folded", await page.evaluate(() => !document.querySelector('details[data-task-section="idle"]').open));

    // A narrow board starts closed too, and widening it does not open anything.
    const second = await openBoardPanel(browser, origin, 560);
    try {
      const narrow = await second.page.evaluate(() => {
        const view = document.querySelector("#board-view");
        return { open: view.classList.contains("is-inspector-open"), shown: view.querySelector(".agent-inspector").checkVisibility() };
      });
      await second.page.evaluate(() => { document.querySelector("#board-view").style.width = "1120px"; });
      await boardWidth(second.page, 1120);
      const widened = await second.page.evaluate(() => ({ open: document.querySelector("#board-view").classList.contains("is-inspector-open"), shown: document.querySelector("#board-view .agent-inspector").checkVisibility() }));
      ok("a narrow board starts closed and widening it opens nothing", !narrow.open && !narrow.shown && !widened.open && !widened.shown, JSON.stringify({ narrow, widened }));
    } finally {
      await second.page.close();
    }

    await page.click(".task-board-row.is-attention .task-board-action");
    // Relations: a parent with one helper reads left to right; the question is said once.
    await page.evaluate(() => { document.querySelector('[data-board-mode="graph"]').click(); });
    await page.waitForSelector(".agent-graph-team");
    await page.waitForFunction(() => document.querySelector('#board-view .agent-graph-team.is-lead .agent-graph-limb'));
    await boardWidth(page, 1120);
    const graph = await page.evaluate(() => {
      const view = document.querySelector("#board-view");
      const lead = view.querySelector(".agent-graph-team.is-lead");
      const parent = lead.firstElementChild.getBoundingClientRect(), helper = lead.querySelector(".agent-graph-limb").getBoundingClientRect();
      const visible = (node) => node.checkVisibility();
      const ask = "세션 유지 방식을 선택해 주세요.";
      const said = [...view.querySelectorAll(".agent-inspector *")].filter((node) => node.children.length === 0 && visible(node)
        && node.textContent.trim() === ask);
      // Measured, not assumed: the share of each box that lies inside the graph's own scroll viewport.
      const port = view.querySelector(".agent-graph-scroll").getBoundingClientRect();
      const inside = (box) => Math.max(0, Math.min(box.right, port.right) - Math.max(box.left, port.left))
        * Math.max(0, Math.min(box.bottom, port.bottom) - Math.max(box.top, port.top)) / (box.width * box.height);
      const group = view.querySelector(".agent-graph-team.is-selected, .agent-graph-node.is-selected")?.getBoundingClientRect();
      return { parentSeen: inside(parent), helperSeen: inside(helper), groupSeen: group ? inside(group) : 0,
        parentTop: Math.round(parent.top), helperTop: Math.round(helper.top),
        copy: view.querySelector(".agent-graph-scope-copy").textContent,
        said: said.length, toggle: view.querySelector(".agent-inspector .board-card-ask")?.tagName ?? null,
        expanded: view.querySelector(".agent-inspector .board-card-ask")?.getAttribute("aria-expanded") ?? null,
        fieldName: view.querySelector(".agent-inspector .board-ask-field")?.getAttribute("aria-label") ?? null };
    });
    ok("on the first 1120×680 panel the parent, its helper and the selected group are fully in the graph's view, and a board with no coordinator does not claim one column per coordinator",
      graph.parentSeen > 0.99 && graph.helperSeen > 0.99 && graph.groupSeen > 0.99 && !graph.copy.includes("코디마다 한 열"), JSON.stringify(graph));
    ok("the relation inspector says the open question once, keeping its collapse button and the input's name",
      graph.said === 1 && graph.toggle === "BUTTON" && graph.expanded === "true" && graph.fieldName === "세션 유지 방식을 선택해 주세요.", JSON.stringify(graph));
    await page.evaluate(() => { document.querySelector("#board-view").style.width = "700px"; });
    await boardWidth(page, 700);
    const stacked = await page.evaluate(() => {
      const lead = document.querySelector("#board-view .agent-graph-team.is-lead");
      const parent = lead.firstElementChild.getBoundingClientRect(), helper = lead.querySelector(".agent-graph-limb").getBoundingClientRect();
      return { below: helper.top >= parent.bottom - 1 };
    });
    ok("a narrow picture keeps the helper under its parent", stacked.below, JSON.stringify(stacked));
    ok("the wide board raises no browser errors", faults.length === 0, faults.join("\n"));
  } finally {
    await page.close();
  }
}

if (import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const { files, origin } = await createWindowServer();
  const browser = await chromium.launch({ headless: true });
  let failures = 0;
  try {
    await testTaskBoard(browser, origin, (name, pass, detail = "") => {
      console.log(`${pass ? "PASS" : "FAIL"} ${name}${!pass && detail ? `\n${detail}` : ""}`);
      if (!pass) failures++;
    });
  } finally {
    await browser.close();
    files.close();
  }
  if (failures) process.exitCode = 1;
}
