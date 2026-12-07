// 받은 편지함 (t-67483) — what waits on the person, from every project, on one page.
//
// Rust reads it (`board_inbox`: the ledger's desk and the panes, counted once). This
// suite stands in for that answer and checks the window: the sidebar's one door and its
// number, the page's tabs and their numbers, the list beside the preview, the answer given
// where the letter is read (the ledger's own `desk_reply`), a question closed without an
// answer (the ledger's own `question-close`, t-83281), a read that costs no frame, and the
// 100-letter paint. The numbers come from Rust's `counts`; this screen never recounts.
//
//   WINDOW_SUITES=inbox node ui/tests/window.mjs
//   INBOX_REPORT=1 prints the measured numbers (screens crossed, read delay, 100-letter paint).
const MINUTE = 60_000;
const PAINT_ROWS = 100;
const PAINT_RUNS = 9;
/* Q5 of the draft: three milliseconds for a hundred letters, a fifth of a frame. */
const PAINT_BUDGET_MS = 3;

/* A synthetic ledger letter (acme, example.com, /Users/dev). */
function letter(now, over = {}) {
  return {
    run: "run-a", id: "m-q1", kind: "question", from: "pane:team-a/%7", worker: "w-2043", task_id: "t-2041",
    task: "결제 화면 문구", body: "이 변경을 main에 바로 올려도 될까요?", reason: null, resets_at_ms: null,
    since_ms: null, category: null, routed: null, rung: null, switched_to: null, scope: null,
    created_ms: now - 4 * MINUTE, delivery: "delivered", delivery_id: "d-q", batch: 1, notices: 1, ...over,
  };
}

function item(tab, what, over = {}) {
  return { id: `${over.run ?? "run-a"}/${over.letter?.id ?? what}`, tab, what, run: "run-a", project: "acme-web", at_ms: 0, seat: true, ...over };
}

/* The page's example: three questions over two runs (one run this window holds no seat of),
 * two hand-ins, a stopped pane and a quota wall, three notices (two letters in one batch, and
 * a landing line). `counts` is what Rust says; it is deliberately not derived here. */
export function inboxFixture(now = Date.now()) {
  const q = (id, run, seat, ago, body, extra = {}) => item("question", "question", {
    id: `${run}/${id}`, run, seat, at_ms: now - ago * MINUTE, project: run === "run-a" ? "acme-web" : "acme-api",
    letter: letter(now, { run, id, created_ms: now - ago * MINUTE, body, ...extra }),
  });
  const hand = (id, title, ago, attempt, withdrawn = null) => item("handoff", "handoff", {
    id: `handoff:run-a/${id}`, at_ms: now - ago * MINUTE,
    task: {
      run: "run-a", id, title, stage: "reported", parent: null, parent_title: null, gate: null, blocked_by: [], closed: null,
      created_ms: now - ago * MINUTE, cost: null, writing: null, left: null,
      progress: { stage: "report_only", attempt, source: "a1b2c3d", ...(withdrawn === null ? {} : { withdrawn }) },
      times: { started_ms: now - 60 * MINUTE, handed_ms: now - ago * MINUTE },
      hand_in: { conditions: [{ number: 1, text: "시험 12개가 통과함", state: "checked" }], decisions: "오류 문구를 한 줄로", blocked: "", next: "" },
    },
  });
  const news = (tab, what, id, ago, extra = {}) => item(tab, what, {
    id: `run-a/${id}`, at_ms: now - ago * MINUTE,
    letter: letter(now, { id, kind: what, body: "", created_ms: now - ago * MINUTE, delivery_id: "d-n", batch: 2, worker: "w-2024", ...extra }),
  });
  const items = [
    q("m-q1", "run-a", true, 4, "이 변경을 main에 바로 올려도 될까요?"),
    q("m-q2", "run-a", true, 11, "느린 쿼리 두 개 중 어느 쪽을 먼저 고칠까요?", { delivery_id: "d-q2" }),
    q("m-q3", "run-b", false, 38, "알림 끄기 버튼을 설정 맨 위로 옮겨도 되나요?"),
    hand("t-2033", "로그인 오류 문구", 7, "dp-2033"),
    // The coordinator took back its verification of this one (t-81913).
    hand("t-2025", "홈 화면 빈 상태", 26, "dp-2025", "빈 상태 그림이 어두운 화면에서 안 보임"),
    item("blocked", "pane_blocked", {
      id: "pane:term:5@1", run: null, project: "wt-c", at_ms: now - 2 * MINUTE, seat: false,
      pane: { pane: "term:5", agent: "claude", worktree: "/Users/dev/acme-api/wt-c", waiting: "blocked", since_ms: now - 2 * MINUTE },
    }),
    news("blocked", "quota_walled", "m-wall", 19, { delivery: "pending", delivery_id: null, batch: null, resets_at_ms: now + 40 * MINUTE }),
    news("notice", "went_quiet", "m-n1", 5, { reason: "stalled" }),
    news("notice", "model_deviated", "m-n3", 15, { switched_to: "claude-sonnet-5-5", scope: "session", category: "cyber" }),
    item("notice", "landing", { id: "landing:run-a:2", at_ms: 0, landing: 2 }),
  ];
  const counts = { all: 10, question: 3, handoff: 2, blocked: 2, notice: 3, waiting: 7 };
  return { items, counts };
}

export async function testInbox(browser, origin, standBackend, ok) {
  const page = await browser.newPage();
  await standBackend(page);
  await page.addInitScript(() => {
    const base = window.__TAURI__.core.invoke;
    window.__INBOX__ = { snapshot: { items: [], counts: { all: 0, question: 0, handoff: 0, blocked: 0, notice: 0, waiting: 0 } }, calls: [], fail: new Set(), failWith: new Map(), already: new Set(), answered: new Set(), asks: 0, removeOnSettle: false, onClearFinish: null };
    window.__TAURI__.core.invoke = (name, args) => {
      const state = window.__INBOX__;
      if (name === "board_inbox") {
        state.asks += 1;
        if (state.failRead) return Promise.reject("the inbox could not be read");
        // A test that holds the answers resolves each one itself, in the order it chooses.
        if (state.held) return new Promise((resolve) => state.held.push(resolve));
        return Promise.resolve(JSON.parse(JSON.stringify(state.snapshot)));
      }
      if (["desk_reply", "desk_ack", "desk_review_pass", "desk_question_close", "clear_finish_mark"].includes(name)) {
        state.calls.push({ name, args: JSON.parse(JSON.stringify(args ?? {})) });
        const key = `${name}:${args?.message ?? args?.delivery ?? args?.task ?? args?.pane ?? ""}`;
        if (state.fail.has(key)) {
          state.fail.delete(key);
          return Promise.reject("the ledger refused");
        }
        if (state.failWith.has(key)) {
          const words = state.failWith.get(key);
          state.failWith.delete(key);
          return Promise.reject(words);
        }
        if (state.removeOnSettle) {
          if (name === "clear_finish_mark") {
            const before = state.snapshot.items.length;
            state.snapshot.items = state.snapshot.items.filter(
              (one) => !(one.what === "pane_finished" && one.pane?.pane === args?.pane),
            );
            const dropped = before - state.snapshot.items.length;
            state.snapshot.counts.all = Math.max(0, state.snapshot.counts.all - dropped);
            state.snapshot.counts.notice = Math.max(0, state.snapshot.counts.notice - dropped);
            if (typeof state.onClearFinish === "function") state.onClearFinish(args);
          } else if (name === "desk_ack") {
            const before = state.snapshot.items.length;
            state.snapshot.items = state.snapshot.items.filter(
              (one) => one.letter?.delivery_id !== args?.delivery,
            );
            const dropped = before - state.snapshot.items.length;
            state.snapshot.counts.all = Math.max(0, state.snapshot.counts.all - dropped);
            state.snapshot.counts.notice = Math.max(0, state.snapshot.counts.notice - dropped);
          }
        }
        if (name === "desk_question_close") {
          // The verb's own answer: the close's record, or the standing one with `already`.
          const answered = state.answered.has(args.message);
          const already = state.already.has(args.message) || answered;
          return Promise.resolve({
            questionId: args.message, runId: args.run, closed: true, already,
            ...(answered ? { answerId: `m-answer-${args.message}` } : {}),
            closeId: `m-close-${args.message}`, closedBy: `run:${args.run}`, ...(already ? {} : { note: args.reason }),
          });
        }
        return Promise.resolve(name === "clear_finish_mark" ? false : { receipt: "r-1" });
      }
      return base(name, args);
    };
  });
  await page.goto(`${origin}/index.html`);
  await page.waitForFunction(() => typeof BOUND !== "undefined" && BOUND.size > 0);

  const fixture = inboxFixture();
  const setSnapshot = (snapshot) =>
    page.evaluate(async (snapshot) => {
      window.__INBOX__.snapshot = snapshot;
      await refreshInbox();
    }, snapshot);
  await setSnapshot(fixture);

  // The sidebar keeps one line for it, and the two lists it absorbs are gone.
  const door = await page.evaluate(() => {
    const row = document.getElementById("nav-inbox");
    return {
      row: Boolean(row),
      inNav: row?.parentElement?.classList.contains("nav-rows") === true,
      badge: row?.querySelector(".nav-badge")?.textContent ?? null,
      badgeShown: row ? !row.querySelector(".nav-badge").hidden : false,
      oldList: Boolean(document.getElementById("waiting-list")),
      oldRow: Boolean(document.getElementById("nav-attention")),
    };
  });
  ok("the sidebar has one 받은 편지함 row in the shortcut rows", door.row && door.inNav, JSON.stringify(door));
  ok("its number is what Rust counts as waiting (7), not a recount", door.badge === "7" && door.badgeShown, JSON.stringify(door));
  ok("「나를 기다림」 and 「주의 필요」 left the sidebar", !door.oldList && !door.oldRow, JSON.stringify(door));

  // The same number stands on the status bar — the most urgent count is not locked inside the tab (11-23).
  const owed = await page.evaluate(() => {
    const row = document.getElementById("sb-owed");
    return { shown: row ? !row.hidden : false, words: row?.querySelector("#sb-owed-words")?.textContent ?? null };
  });
  ok("the status bar says 답할 일 7 — the same number, before any tab opens", owed.shown && owed.words === "답할 일 7", JSON.stringify(owed));

  // The same answer in another language (I-audit1129-8): the inbox repaints only when its
  // answer changes, so the language change has to repaint the line itself. Back to Korean
  // after, for the words the rest of this suite reads.
  const owedEn = await page.evaluate(async () => {
    await setLocale("en", { refresh: false, persist: false });
    const row = document.getElementById("sb-owed");
    const seen = { words: row?.querySelector("#sb-owed-words")?.textContent ?? null, label: row?.getAttribute("aria-label") ?? null };
    await setLocale("ko", { refresh: false, persist: false });
    return seen;
  });
  ok("in English the same line says 7 to answer", owedEn.words === "7 to answer" && owedEn.label === "7 waiting on you — open the inbox", JSON.stringify(owedEn));

  // One screen from the start to the answer sent (the old road crossed three: sidebar card,
  // task board, the answer box). A screen is the active tab; its changes are counted.
  const screens = await page.evaluate(() => {
    const seen = [];
    const note = () => {
      if (seen.at(-1) !== activeTabId) seen.push(activeTabId);
    };
    note();
    document.getElementById("nav-inbox").click();
    note();
    return seen;
  });
  const opened = await page.waitForSelector(".inbox-view:not([hidden]) .inbox-list .inbox-row", { timeout: 5000 }).then(() => true, () => false);
  ok("the door opens the page with the list in it", opened);
  const sendOne = await page.evaluate(() => {
    const view = document.querySelector(".inbox-view:not([hidden])");
    const seen = [activeTabId];
    const note = () => {
      if (seen.at(-1) !== activeTabId) seen.push(activeTabId);
    };
    view.querySelector('.inbox-tab[data-inbox-tab="question"]').click();
    note();
    view.querySelector('.inbox-row[data-id="run-a/m-q1"]').click();
    note();
    const field = view.querySelector(".inbox-reply-field");
    field.value = "검토 뒤에 올려 주세요.";
    field.dispatchEvent(new Event("input", { bubbles: true }));
    view.querySelector('[data-inbox-act="reply"]').click();
    note();
    return seen;
  });
  const crossed = screens.length - 1 + (sendOne.length - 1);
  ok("a question is answered on one screen (3 before)", crossed === 1, `screens=${JSON.stringify([...screens, ...sendOne])}`);
  const replied = await page.evaluate(() => window.__INBOX__.calls.filter((call) => call.name === "desk_reply"));
  ok(
    "the answer goes by the ledger's own reply, with a retry name",
    replied.length === 1 && replied[0].args.run === "run-a" && replied[0].args.message === "m-q1"
      && replied[0].args.body === "검토 뒤에 올려 주세요." && /^ui-inbox-reply-/.test(replied[0].args.retryRequest ?? ""),
    JSON.stringify(replied),
  );

  // The tabs say Rust's numbers, even where the rows in hand are fewer (the desk sends a window).
  await setSnapshot({ ...inboxFixture(), counts: { all: 40, question: 7, handoff: 2, blocked: 2, notice: 3, waiting: 11 } });
  const said = await page.evaluate(() => ({
    tabs: Object.fromEntries([...document.querySelectorAll(".inbox-view:not([hidden]) .inbox-tab")].map((tab) => [tab.dataset.inboxTab, tab.querySelector(".inbox-tab-count").textContent])),
    badge: document.querySelector("#nav-inbox .nav-badge").textContent,
  }));
  ok(
    "the tabs and the sidebar draw Rust's counts and never count the rows themselves",
    said.tabs.all === "40" && said.tabs.question === "7" && said.tabs.notice === "3" && said.badge === "11",
    JSON.stringify(said),
  );
  await setSnapshot(inboxFixture());

  // Tabs narrow the list; blocked rows are marked by a shape and a word, not colour alone.
  const byTab = await page.evaluate(() => {
    const view = document.querySelector(".inbox-view:not([hidden])");
    const out = {};
    for (const tab of ["all", "question", "handoff", "blocked", "notice"]) {
      view.querySelector(`.inbox-tab[data-inbox-tab="${tab}"]`).click();
      out[tab] = [...view.querySelectorAll(".inbox-row")].map((row) => row.dataset.kind);
    }
    return out;
  });
  ok(
    "the tabs narrow the list to their own kind, and 전체 keeps the page's order",
    byTab.all.length === 10 && byTab.question.every((kind) => kind === "question") && byTab.question.length === 3
      && byTab.handoff.length === 2 && byTab.blocked.length === 2 && byTab.notice.length === 3
      && byTab.all.slice(0, 3).every((kind) => kind === "question"),
    JSON.stringify(byTab),
  );
  const blockedMark = await page.evaluate(() => {
    const view = document.querySelector(".inbox-view:not([hidden])");
    view.querySelector('.inbox-tab[data-inbox-tab="blocked"]').click();
    return [...view.querySelectorAll(".inbox-row")].map((row) => ({
      word: row.querySelector(".inbox-kind").textContent,
      shape: Boolean(row.querySelector(".inbox-kind svg, .inbox-kind[data-shape]")),
      sr: row.querySelector(".inbox-kind").classList.contains("sr"),
    }));
  });
  ok("a blocked row keeps 막힘 for screen readers without a visible pill", blockedMark.every((mark) => mark.word === "막힘" && mark.shape && mark.sr), JSON.stringify(blockedMark));

  // A blocked pane gets one door: open the pane. Allow and deny are never pressed from here.
  const blockedPane = await page.evaluate(() => {
    const view = document.querySelector(".inbox-view:not([hidden])");
    view.querySelector('.inbox-row[data-id="pane:term:5@1"]').click();
    const shown = [...view.querySelectorAll(".inbox-preview [data-inbox-act]")].filter((button) => button.checkVisibility());
    const acts = shown.map((button) => button.dataset.inboxAct);
    return { acts, allowDeny: /허용|거절|allow|deny/i.test(shown.map((button) => button.textContent).join(" ")) };
  });
  ok(
    "a stopped pane has only 판 열기 (and the queue's 다음 편지) — no allow or deny from the page",
    JSON.stringify(blockedPane.acts) === JSON.stringify(["open-pane", "next"]) && !blockedPane.allowDeny,
    JSON.stringify(blockedPane),
  );

  // A hand-in is passed by the ledger's own pass, naming the attempt and the source the page read.
  const passed = await page.evaluate(() => {
    const view = document.querySelector(".inbox-view:not([hidden])");
    view.querySelector('.inbox-tab[data-inbox-tab="handoff"]').click();
    view.querySelector('.inbox-row[data-id="handoff:run-a/t-2033"]').click();
    view.querySelector('[data-inbox-act="pass"]').click();
    return window.__INBOX__.calls.filter((call) => call.name === "desk_review_pass");
  });
  ok(
    "확인 on a hand-in passes it with its attempt and source",
    passed.length === 1 && passed[0].args.run === "run-a" && passed[0].args.task === "t-2033"
      && passed[0].args.attempt === "dp-2033" && passed[0].args.source === "a1b2c3d",
    JSON.stringify(passed),
  );

  // The result moved between the read and the press: the row says so in the person's words,
  // and the same press, under the same request name, is the way on (t-89474 r1 P3-2).
  const moved = await page.evaluate(async () => {
    const view = document.querySelector(".inbox-view:not([hidden])");
    window.__INBOX__.failWith.set("desk_review_pass:t-2033",
      "t-2033's result changed after you read it, so nothing was written; read it again and write from that");
    inboxPresses.clear();
    view.querySelector('[data-inbox-act="pass"]').click();
    await new Promise((done) => setTimeout(done, 0));
    await new Promise((done) => requestAnimationFrame(done));
    const said = [...inboxPresses.values()][0]?.error ?? "";
    inboxPresses.clear();
    return { said };
  });
  ok(
    "a result that moved under the press says so to the person, not in the ledger's English",
    moved.said.includes("결과가 바뀌었어요") && moved.said.includes("다시 누르세요")
      && !moved.said.includes("read it again"),
    JSON.stringify(moved),
  );

  // A hand-in whose verification the coordinator withdrew takes no pass here: the page says it
  // was withdrawn and why, and that a new review or a new hand-in is what passes it (t-81913).
  const withdrawn = await page.evaluate(() => {
    const view = document.querySelector(".inbox-view:not([hidden])");
    window.__INBOX__.calls.length = 0;
    view.querySelector('.inbox-tab[data-inbox-tab="handoff"]').click();
    view.querySelector('.inbox-row[data-id="handoff:run-a/t-2025"]').click();
    const pass = view.querySelector('[data-inbox-act="pass"]');
    const shown = pass.checkVisibility();
    pass.click();
    return {
      title: view.querySelector(".inbox-pv-title").textContent,
      note: view.querySelector(".inbox-preview .inbox-note")?.textContent ?? "",
      shown,
      sent: window.__INBOX__.calls.filter((call) => call.name === "desk_review_pass").length,
    };
  });
  ok(
    "a withdrawn hand-in shows the withdrawal and why in place of 확인, and a press sends nothing",
    !withdrawn.shown && withdrawn.sent === 0
      && withdrawn.title === "홈 화면 빈 상태 검증이 철회됐습니다 — 빈 상태 그림이 어두운 화면에서 안 보임"
      && withdrawn.note === "새 검수 결과를 적거나 새로 넘겨야 다시 통과됩니다.",
    JSON.stringify(withdrawn),
  );

  // A question of a run this window holds no seat of cannot be answered here, and says so.
  const noSeat = await page.evaluate(() => {
    const view = document.querySelector(".inbox-view:not([hidden])");
    view.querySelector('.inbox-tab[data-inbox-tab="question"]').click();
    view.querySelector('.inbox-row[data-id="run-b/m-q3"]').click();
    return {
      field: view.querySelector(".inbox-reply-field").checkVisibility(),
      reply: view.querySelector('[data-inbox-act="reply"]').checkVisibility(),
      closeField: view.querySelector(".inbox-close-field")?.checkVisibility() ?? false,
      close: view.querySelector('[data-inbox-act="close"]')?.checkVisibility() ?? false,
      note: view.querySelector(".inbox-preview .inbox-note")?.textContent ?? "",
    };
  });
  ok("without the run's seat there is no answer box, only the reason", !noSeat.field && !noSeat.reply && noSeat.note.length > 0, JSON.stringify(noSeat));
  ok("without the run's seat there is no 답 없이 닫기 either", !noSeat.closeField && !noSeat.close, JSON.stringify(noSeat));

  // A failed answer keeps its retry name, so pressing again replays one receipt.
  const retried = await page.evaluate(async () => {
    window.__INBOX__.fail.add("desk_reply:m-q2");
    window.__INBOX__.calls.length = 0;
    const view = document.querySelector(".inbox-view:not([hidden])");
    view.querySelector('.inbox-row[data-id="run-a/m-q2"]').click();
    const field = view.querySelector(".inbox-reply-field");
    field.value = "색인부터 고치세요.";
    field.dispatchEvent(new Event("input", { bubbles: true }));
    view.querySelector('[data-inbox-act="reply"]').click();
    await new Promise((resolve) => setTimeout(resolve, 50));
    view.querySelector('[data-inbox-act="reply"]').click();
    await new Promise((resolve) => setTimeout(resolve, 50));
    return window.__INBOX__.calls.filter((call) => call.name === "desk_reply").map((call) => call.args.retryRequest);
  });
  ok("a refused answer is retried under the same name", retried.length === 2 && retried[0] === retried[1], JSON.stringify(retried));

  // A question nobody will answer closes without an answer (t-83281): one line of why, one call
  // to the ledger's own `question-close` as the run's seat, and the row reads 「닫힘 · 까닭」 until
  // the ledger's next reading leaves it out of the list and out of Rust's numbers.
  const withOpen = (() => {
    const base = inboxFixture();
    const now = Date.now();
    const open = (id, ago, body) => ({
      ...base.items[0], id: `run-a/${id}`, at_ms: now - ago * MINUTE,
      letter: { ...base.items[0].letter, id, body, created_ms: now - ago * MINUTE, delivery_id: `d-${id}` },
    });
    return {
      items: [open("m-q4", 1, "예전 결제 화면도 같이 고칠까요?"), open("m-q5", 2, "로그 파일을 지워도 될까요?"),
        open("m-q6", 3, "배포 전에 한 번 더 볼까요?"), open("m-q7", 4, "그 판은 이미 닫혔나요?"),
        open("m-q8", 5, "자리가 없는 런의 질문인가요?"), open("m-q9", 6, "원장이 잠깐 안 열리나요?"), ...base.items],
      counts: { ...base.counts, all: base.counts.all + 6, question: base.counts.question + 6, waiting: base.counts.waiting + 6 },
    };
  })();
  await setSnapshot(withOpen);
  const closing = await page.evaluate(async () => {
    const view = document.querySelector(".inbox-view:not([hidden])");
    window.__INBOX__.calls.length = 0;
    view.querySelector('.inbox-tab[data-inbox-tab="question"]').click();
    view.querySelector('.inbox-row[data-id="run-a/m-q4"]').click();
    const field = () => view.querySelector(".inbox-close-field");
    const button = () => view.querySelector('[data-inbox-act="close"]');
    const shown = (node) => node?.checkVisibility() ?? false;
    const offered = shown(field()) && shown(button()) && button().textContent === "답 없이 닫기";
    const limit = field()?.maxLength ?? -1;
    const named = typeof INBOX_CLOSE_REASON_MAX === "number" ? INBOX_CLOSE_REASON_MAX : -2;
    // Without a reason nothing leaves: the page asks for the one line instead.
    button()?.click();
    await new Promise((resolve) => setTimeout(resolve, 20));
    const unreasoned = {
      sent: window.__INBOX__.calls.length,
      error: view.querySelector(".inbox-close .inbox-error")?.textContent ?? "",
    };
    if (field()) {
      field().value = "이미 다른 과업에서 끝난 일";
      field().dispatchEvent(new Event("input", { bubbles: true }));
    }
    button()?.click();
    await new Promise((resolve) => setTimeout(resolve, 50));
    const row = view.querySelector('.inbox-row[data-id="run-a/m-q4"]');
    return {
      offered, limit, named, unreasoned,
      calls: window.__INBOX__.calls.filter((call) => call.name === "desk_question_close").map((call) => call.args),
      rowTitle: row?.querySelector(".inbox-row-title").textContent ?? null,
      title: view.querySelector(".inbox-pv-title").textContent,
      left: [shown(field()), shown(button()), shown(view.querySelector(".inbox-reply-field")), shown(view.querySelector('[data-inbox-act="reply"]'))],
      note: view.querySelector(".inbox-preview .inbox-note")?.textContent ?? "",
    };
  });
  ok("a question in a run this window sits for offers 답 없이 닫기 beside one line of why", closing.offered, JSON.stringify(closing));
  ok("the reason field takes the one named length and no more (t-84271 ①)", closing.limit === closing.named && closing.named > 0, JSON.stringify(closing));
  ok("a close without a reason sends nothing and says the one line is needed", closing.unreasoned.sent === 0 && closing.unreasoned.error.length > 0, JSON.stringify(closing.unreasoned));
  ok(
    "답 없이 닫기 calls the ledger's question-close once, with the run, the question, the reason and a retry name",
    closing.calls.length === 1 && closing.calls[0].run === "run-a" && closing.calls[0].message === "m-q4"
      && closing.calls[0].reason === "이미 다른 과업에서 끝난 일" && /^ui-inbox-close-/.test(closing.calls[0].retryRequest ?? ""),
    JSON.stringify(closing.calls),
  );
  ok(
    "the closed question reads 「닫힘 · 까닭」 in its row and its preview, with nothing left to answer or close",
    closing.rowTitle === "닫힘 · 이미 다른 과업에서 끝난 일" && closing.title === closing.rowTitle
      && closing.left.every((one) => one === false) && closing.note === "답 없이 닫음 · 원장에 적히면 목록에서 빠져요",
    JSON.stringify(closing),
  );

  // A close the ledger refused keeps its name, so pressing again replays one receipt; a question the
  // ledger already holds closed answers `already` and reads the same, with no error left.
  const again = await page.evaluate(async () => {
    const view = document.querySelector(".inbox-view:not([hidden])");
    window.__INBOX__.fail.add("desk_question_close:m-q5");
    window.__INBOX__.already.add("m-q5");
    view.querySelector('.inbox-row[data-id="run-a/m-q5"]').click();
    const field = view.querySelector(".inbox-close-field");
    if (field) {
      field.value = "질문한 판이 사라짐";
      field.dispatchEvent(new Event("input", { bubbles: true }));
    }
    view.querySelector('[data-inbox-act="close"]')?.click();
    await new Promise((resolve) => setTimeout(resolve, 50));
    const refused = view.querySelector(".inbox-close .inbox-error")?.textContent ?? "";
    const refusedTitle = view.querySelector(".inbox-close .inbox-error")?.dataset.tip ?? "";
    view.querySelector('[data-inbox-act="close"]')?.click();
    await new Promise((resolve) => setTimeout(resolve, 50));
    return {
      refused, refusedTitle,
      names: window.__INBOX__.calls.filter((call) => call.name === "desk_question_close" && call.args.message === "m-q5").map((call) => call.args.retryRequest),
      rowTitle: view.querySelector('.inbox-row[data-id="run-a/m-q5"] .inbox-row-title')?.textContent ?? null,
      error: view.querySelector(".inbox-close .inbox-error")?.checkVisibility() ?? false,
    };
  });
  ok("a refused close says so and is retried under the same name", again.refused.length > 0 && again.names.length === 2 && again.names[0] === again.names[1], JSON.stringify(again));
  ok(
    "a refused close says one sentence of its own, and the ledger's words are its hover (t-84271 ③)",
    again.refused === "답 없이 닫지 못했습니다 — 까닭은 이 줄에 포인터를 올리면 보입니다." && again.refusedTitle === "the ledger refused",
    JSON.stringify(again),
  );
  ok("a question the ledger already holds closed reads 「닫힘 · 까닭」 the same, with no error", again.rowTitle === "닫힘 · 질문한 판이 사라짐" && !again.error, JSON.stringify(again));

  // What a refusal tells the person to do depends on why (t-85293 r2 P2-2). Only a refusal that
  // pressing again can lift says "press again"; a question whose asker is gone says the way out in
  // the sentence itself (close it without an answer), a window without the run's seat says where to
  // go, and any other refusal says the ledger's words are on the line's hover. The name stays.
  const refusals = await page.evaluate(async () => {
    const view = document.querySelector(".inbox-view:not([hidden])");
    const state = window.__INBOX__;
    const type = (selector, text) => {
      const field = view.querySelector(selector);
      field.value = text;
      field.dispatchEvent(new Event("input", { bubbles: true }));
    };
    const press = async (id, act, fieldSelector, text, name, words) => {
      view.querySelector(`.inbox-row[data-id="run-a/${id}"]`).click();
      type(fieldSelector, text);
      state.failWith.set(`${name}:${id}`, words);
      view.querySelector(`[data-inbox-act="${act}"]`).click();
      await new Promise((resolve) => setTimeout(resolve, 50));
      const line = view.querySelector(act === "reply" ? ".inbox-reply .inbox-error" : ".inbox-close .inbox-error");
      return { text: line?.textContent ?? "", tip: line?.dataset.tip ?? "", shown: line?.checkVisibility() ?? false };
    };
    const gone = await press("m-q7", "reply", ".inbox-reply-field", "색인부터 고치세요.", "desk_reply",
      "unroutable address: pane:team-a/%7 — that pane no longer holds a seat (its window restarted or its pane ended)");
    const noSeat = await press("m-q8", "reply", ".inbox-reply-field", "색인부터 고치세요.", "desk_reply", "the run has no live coordinator seat");
    const otherWindow = await press("m-q8", "close", ".inbox-close-field", "자리가 없는 런", "desk_question_close",
      "this window does not hold the run's coordinator seat");
    const busy = await press("m-q9", "close", ".inbox-close-field", "잠깐 안 열림", "desk_question_close", "orchestration runtime unavailable");
    const busyReply = await press("m-q9", "reply", ".inbox-reply-field", "다시 보내 봅니다.", "desk_reply", "orchestration runtime unavailable");
    return { gone, noSeat, otherWindow, busy, busyReply };
  });
  ok(
    "a reply to a question whose asker is gone says the way out in the sentence, not only on hover",
    refusals.gone.shown && refusals.gone.text === "답을 보내지 못했습니다 — 질문한 판이 사라졌습니다. 「답 없이 닫기」로 닫을 수 있습니다."
      && refusals.gone.tip.startsWith("unroutable address"),
    JSON.stringify(refusals.gone),
  );
  ok(
    "a refusal because this window holds no seat of the run says where to go, never to press again",
    refusals.noSeat.text === "답을 보내지 못했습니다 — 이 런의 코디 자리를 이 창이 쥐고 있지 않습니다. 코디 자리가 있는 창에서 보내 주세요."
      && refusals.otherWindow.text === "답 없이 닫지 못했습니다 — 이 런의 코디 자리를 이 창이 쥐고 있지 않습니다. 코디 자리가 있는 창에서 닫아 주세요.",
    JSON.stringify([refusals.noSeat, refusals.otherWindow]),
  );
  ok(
    "only a refusal pressing again can lift says so",
    refusals.busy.text === "답 없이 닫지 못했습니다 — 잠시 뒤 다시 눌러 주세요."
      && refusals.busyReply.text === "답을 보내지 못했습니다 — 잠시 뒤 다시 눌러 주세요.",
    JSON.stringify([refusals.busy, refusals.busyReply]),
  );
  ok(
    "no refusal that pressing again cannot lift tells the person to press again",
    [refusals.gone, refusals.noSeat, refusals.otherWindow].every((one) => !one.text.includes("다시 눌러")),
    JSON.stringify(refusals),
  );

  // A question someone answered meanwhile answers `already` with the answer's id: the row says it was
  // answered, not closed (t-84271 ②).
  const meanwhile = await page.evaluate(async () => {
    const view = document.querySelector(".inbox-view:not([hidden])");
    window.__INBOX__.answered.add("m-q6");
    view.querySelector('.inbox-row[data-id="run-a/m-q6"]').click();
    const field = view.querySelector(".inbox-close-field");
    field.value = "이미 끝난 일";
    field.dispatchEvent(new Event("input", { bubbles: true }));
    view.querySelector('[data-inbox-act="close"]')?.click();
    await new Promise((resolve) => setTimeout(resolve, 50));
    return {
      rowTitle: view.querySelector('.inbox-row[data-id="run-a/m-q6"] .inbox-row-title')?.textContent ?? null,
      title: view.querySelector(".inbox-pv-title").textContent,
      note: view.querySelector(".inbox-preview .inbox-note")?.textContent ?? "",
      closed: (view.querySelector(".inbox-row-title")?.textContent ?? "").includes("닫힘"),
    };
  });
  ok(
    "a question answered meanwhile reads 「이미 답함」 in its row and preview, not 「닫힘」",
    meanwhile.rowTitle === "이미 답함" && meanwhile.title === "이미 답함"
      && meanwhile.note === "그 사이 다른 쪽에서 답했어요 · 원장에 적히면 목록에서 빠져요",
    JSON.stringify(meanwhile),
  );

  // The ledger's next reading leaves both out; the numbers are Rust's again, one fewer each.
  await setSnapshot(inboxFixture());
  const closedOut = await page.evaluate(() => {
    const view = document.querySelector(".inbox-view:not([hidden])");
    return {
      rows: ["run-a/m-q4", "run-a/m-q5"].filter((id) => view.querySelector(`.inbox-row[data-id="${id}"]`)),
      count: view.querySelector('.inbox-tab[data-inbox-tab="question"] .inbox-tab-count').textContent,
      badge: document.querySelector("#nav-inbox .nav-badge").textContent,
    };
  });
  ok("closed questions leave the list and the open numbers when the ledger reads them out", closedOut.rows.length === 0 && closedOut.count === "3" && closedOut.badge === "7", JSON.stringify(closedOut));

  // Two reads of the same checkout answered in reverse (nav-195 review #3): the newer ask's answer
  // stands, and the older one, landing last, does not take back the letter it lacked, nor the read
  // mark and the answer written on that letter meanwhile.
  const heldAt = Date.now();
  const olderAnswer = inboxFixture(heldAt);
  const newerAnswer = inboxFixture(heldAt);
  newerAnswer.items.push(item("question", "question", {
    id: "run-a/m-q9", at_ms: heldAt - MINUTE,
    letter: letter(heldAt, { id: "m-q9", body: "새로 온 질문", created_ms: heldAt - MINUTE, delivery_id: "d-q9" }),
  }));
  newerAnswer.counts = { ...newerAnswer.counts, all: 11, question: 4, waiting: 8 };
  const reversed = await page.evaluate(async ({ olderAnswer, newerAnswer }) => {
    const state = window.__INBOX__;
    state.held = [];
    const older = refreshInbox();
    const newer = refreshInbox();
    const held = state.held.length;
    const [answerOlder, answerNewer] = state.held;
    state.held = null;
    answerNewer(newerAnswer);
    await newer;
    const view = document.querySelector(".inbox-view:not([hidden])");
    view.querySelector('.inbox-tab[data-inbox-tab="question"]').click();
    view.querySelector('.inbox-row[data-id="run-a/m-q9"]')?.click();
    const field = view.querySelector(".inbox-reply-field");
    if (field) {
      field.value = "새 질문에 쓰던 답";
      field.dispatchEvent(new Event("input", { bubbles: true }));
    }
    answerOlder(olderAnswer);
    await older;
    return {
      held,
      row: Boolean(view.querySelector('.inbox-row[data-id="run-a/m-q9"]')),
      read: inboxRead.has("run-a/m-q9"),
      draft: inboxDrafts.get("run-a/m-q9")?.text ?? null,
      count: view.querySelector('.inbox-tab[data-inbox-tab="question"] .inbox-tab-count').textContent,
    };
  }, { olderAnswer, newerAnswer });
  ok(
    "a late answer for the same checkout does not undo the newer one: its letter, read mark and draft stay",
    reversed.held === 2 && reversed.row && reversed.read && reversed.draft === "새 질문에 쓰던 답" && reversed.count === "4",
    JSON.stringify(reversed),
  );

  // An agent pressing in the window (t-74825): the page answers a look with the marks it draws, and the
  // backend refuses a control whose marks say it is the person's (core `judge`). This stands in for that
  // refusal with the one mark under test, then presses what is left through the page's own road. A row
  // that opens a letter reads it, and a read leaves the ledger's ack — so no row may be an agent's to press.
  await setSnapshot(inboxFixture());
  const agent = await page.evaluate(() => {
    const view = document.querySelector(".inbox-view:not([hidden])");
    view.querySelector('.inbox-tab[data-inbox-tab="notice"]').click();
    window.__INBOX__.calls.length = 0;
    const look = selfActAnswer({ kind: "look" });
    const pressed = [];
    let refused = 0;
    let rowControls = 0;
    for (const control of look.controls) {
      const node = selfActLooks.get(look.lookId)[control.id];
      if (!node.classList.contains("inbox-row")) continue;
      rowControls += 1;
      const said = selfActAnswer({ kind: "facts", lookId: look.lookId, id: control.id });
      if (said.facts.personOnly || said.facts.asking || said.facts.secret || said.facts.terminal || said.facts.setting) {
        refused += 1;
        continue;
      }
      pressed.push(selfActAnswer({ kind: "do", lookId: look.lookId, id: control.id, act: "click", facts: said.facts }).done);
    }
    const dots = [...view.querySelectorAll(".inbox-row")].map((row) => row.dataset.unread);
    return {
      rowControls, refused, pressed: pressed.length,
      acks: window.__INBOX__.calls.filter((call) => call.name === "desk_ack").length,
      calls: window.__INBOX__.calls.length, dots,
    };
  });
  ok("a look of the inbox shows its rows as controls (3 in the notice tab)", agent.rowControls === 3, JSON.stringify(agent));
  ok("every row of the inbox is the person's: an agent's look finds none it may press", agent.refused === agent.rowControls && agent.pressed === 0, JSON.stringify(agent));
  ok("an agent pressing the inbox sends no desk_ack and reads no letter", agent.acks === 0 && agent.calls === 0 && agent.dots.every((dot) => dot === "true"), JSON.stringify(agent));

  // Reading is immediate: the dot is off in the frame the letter opens, and the ack leaves in
  // the same task — but only when every letter of its batch is read (the ledger acks a batch).
  await setSnapshot(inboxFixture());
  const reading = await page.evaluate(() => {
    const view = document.querySelector(".inbox-view:not([hidden])");
    view.querySelector('.inbox-tab[data-inbox-tab="notice"]').click();
    window.__INBOX__.calls.length = 0;
    const row = (id) => view.querySelector(`.inbox-row[data-id="${id}"]`);
    const before = row("run-a/m-n1").dataset.unread;
    row("run-a/m-n1").click();
    const afterFirst = { unread: row("run-a/m-n1").dataset.unread, acks: window.__INBOX__.calls.filter((call) => call.name === "desk_ack").length };
    row("run-a/m-n3").click();
    const acks = window.__INBOX__.calls.filter((call) => call.name === "desk_ack");
    return { before, afterFirst, secondUnread: row("run-a/m-n3").dataset.unread, acks: acks.map((call) => call.args) };
  });
  ok("opening a letter turns its unread dot off in the same frame", reading.before === "true" && reading.afterFirst.unread === "false" && reading.secondUnread === "false", JSON.stringify(reading));
  ok(
    "the ack leaves with the last read letter of its batch, once, by the ledger's batch id",
    reading.afterFirst.acks === 0 && reading.acks.length === 1 && reading.acks[0].delivery === "d-n" && reading.acks[0].run === "run-a",
    JSON.stringify(reading),
  );

  // 안 읽음만 hides what was read.
  const unreadOnly = await page.evaluate(() => {
    const view = document.querySelector(".inbox-view:not([hidden])");
    view.querySelector('.inbox-tab[data-inbox-tab="notice"]').click();
    const all = view.querySelectorAll(".inbox-row").length;
    view.querySelector(".inbox-unread-switch").click();
    const shown = [...view.querySelectorAll(".inbox-row")].map((row) => row.dataset.unread);
    const on = view.querySelector(".inbox-unread-switch").getAttribute("aria-checked");
    view.querySelector(".inbox-unread-switch").click();
    return { all, shown, on };
  });
  ok("「안 읽음만」 keeps only the unread letters", unreadOnly.on === "true" && unreadOnly.shown.every((one) => one === "true") && unreadOnly.shown.length < unreadOnly.all, JSON.stringify(unreadOnly));

  // The page's own order and hands (p-eaa214091ab4c42a): kinds stand under their heads with
  // what waits first, and questions longest-waiting first. The fold limits navigation and
  // bulk ack. Keyboard movement changes selection, while e and Enter act on that selection.
  const ux = await page.evaluate(async () => {
    const view = document.querySelector(".inbox-view:not([hidden])");
    const MIN = 60_000, DAY = 86_400_000, now = Date.now();
    const base = window.__INBOX__;
    const q = (id, ago, body) => ({
      id: `run-a/${id}`, tab: "question", what: "question", run: "run-a", project: "acme-web",
      at_ms: now - ago, seat: true,
      letter: { run: "run-a", id, kind: "question", from: "pane:team-a/%7", worker: "w-2043", task_id: "t-1", task: "일", body, created_ms: now - ago, delivery: "delivered", delivery_id: `d-${id}`, batch: 1, notices: 1 },
    });
    const n = (id, ago, delivery, batch = 1) => ({
      id: `run-a/${id}`, tab: "notice", what: "went_quiet", run: "run-a", project: "acme-web",
      at_ms: now - ago, seat: true,
      letter: { run: "run-a", id, kind: "went_quiet", from: "pane:team-a/%8", worker: "w-1", task_id: "t-2", task: "일", body: "", created_ms: now - ago, delivery: "delivered", delivery_id: delivery, batch, notices: 1 },
    });
    const b = (id, delivery, batch) => {
      const one = n(id, 30 * MIN, delivery, batch);
      return { ...one, tab: "blocked", what: "quota_walled", letter: { ...one.letter, kind: "quota_walled" } };
    };
    base.snapshot = {
      items: [q("m-qa", 5 * MIN, "짧은 질문"), q("m-qb", 3 * 60 * MIN, "오래 기다린 질문"),
        b("m-block", "d-block", 1), b("m-mixed-block", "d-mixed", 2),
        n("m-nb", 2 * DAY, "d-nb"), n("m-na", 30 * MIN, "d-na"), n("m-nc", 5 * MIN, "d-nc"),
        n("m-mixed-notice", 2 * MIN, "d-mixed", 2)],
      counts: { all: 8, question: 2, handoff: 0, blocked: 2, notice: 4, waiting: 4 },
    };
    await refreshInbox();
    base.calls.length = 0;
    const tab = (name) => view.querySelector(`.inbox-tab[data-inbox-tab="${name}"]`).click();
    const rows = () => [...view.querySelectorAll(".inbox-row")].map((r) => r.dataset.id);
    const selected = () => view.querySelector('.inbox-row[aria-selected="true"]');
    const position = () => view.querySelector(".inbox-pos").textContent;
    const next = () => view.querySelector('[data-inbox-act="next"]');
    const key = (key) => (selected() ?? view).dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
    const acks = () => base.calls.filter((call) => call.name === "desk_ack").map((call) => call.args.delivery);
    tab("all");
    const ids = rows();
    const groups = [...view.querySelectorAll(".inbox-group")].map((g) => g.querySelector(".inbox-group-word").textContent);
    const foldBtn = view.querySelector(".inbox-fold-btn");
    const foldText = foldBtn?.textContent ?? "";
    const emptyTabs = [...view.querySelectorAll(".inbox-tab")].filter((b) => b.dataset.empty === "true").map((b) => b.dataset.inboxTab);
    view.querySelector('.inbox-row[data-id="run-a/m-qb"]').click();
    next()?.click();
    const afterNext = selected()?.dataset.id;
    tab("notice");
    const first = { id: selected()?.dataset.id, pos: position() };
    key("j");
    const afterJ = { id: selected()?.dataset.id, focused: selected() === document.activeElement, unread: selected()?.dataset.unread };
    key("j");
    const atEnd = { id: selected()?.dataset.id, nextHidden: next().hidden, pos: position() };
    key("j");
    const afterEnd = selected()?.dataset.id;
    key("k");
    key("k");
    const afterK = { id: selected()?.dataset.id, focused: selected() === document.activeElement, unread: selected()?.dataset.unread };
    const beforeE = acks();
    key("e");
    const eAcks = acks().slice(beforeE.length);
    tab("all");
    const beforeBulk = acks().length;
    view.querySelector("[data-inbox-ackall]")?.click();
    const allAcks = acks().slice(beforeBulk);
    view.querySelector(".inbox-fold-btn")?.click();
    const afterUnfold = rows();
    tab("notice");
    key("k");
    return { ids, groups, foldText, afterUnfold, emptyTabs, first, atEnd, afterEnd, afterJ, afterK, beforeE, eAcks, allAcks, afterNext, beforeEnter: acks().length };
  });
  ok("「전체」 walks the kinds under their heads — 질문 first, 알림 last", ux.groups.join(",") === "질문,막힘,알림", JSON.stringify(ux.groups));
  ok("questions stand longest-waiting first", ux.ids[0] === "run-a/m-qb" && ux.ids[1] === "run-a/m-qa", JSON.stringify(ux.ids));
  ok("a notice past a day folds under one line until pressed", ux.ids.length === 7 && ux.foldText.includes("이전 알림 1개") && ux.afterUnfold.length === 8, JSON.stringify(ux));
  ok("empty kind tabs lose a shade, not their place", ux.emptyTabs.includes("handoff") && !ux.emptyTabs.includes("blocked"), JSON.stringify(ux.emptyTabs));
  ok("selection, position and Next use only visible notices",
    ux.first.id === "run-a/m-na" && ux.first.pos === "편지 1/3" && ux.atEnd.id === "run-a/m-mixed-notice"
      && ux.atEnd.nextHidden && ux.atEnd.pos === "편지 3/3" && ux.afterEnd === ux.atEnd.id, JSON.stringify(ux));
  ok("j and k move focus without marking a letter read or acknowledging it",
    ux.afterJ.id === "run-a/m-nc" && ux.afterK.id === "run-a/m-na" && ux.afterJ.focused && ux.afterK.focused
      && ux.afterJ.unread === "true" && ux.afterK.unread === "true" && ux.beforeE.length === 0, JSON.stringify(ux));
  ok("e presses the selected letter's 「확인」 as its button would", ux.eAcks.length === 1 && ux.eAcks[0] === "d-na", JSON.stringify(ux.eAcks));
  ok("「모두 확인」 skips folded notices, blocked letters and mixed deliveries", ux.allAcks.length === 1 && ux.allAcks[0] === "d-nc", JSON.stringify(ux.allAcks));
  ok("「다음 편지」 lands on the letter after this one", ux.afterNext === "run-a/m-qa", JSON.stringify(ux.afterNext));
  await page.keyboard.press("Enter");
  const enter = await page.evaluate((before) => {
    const row = document.querySelector('.inbox-view:not([hidden]) .inbox-row[aria-selected="true"]');
    const acks = window.__INBOX__.calls.filter((call) => call.name === "desk_ack").slice(before);
    return { id: row?.dataset.id, unread: row?.dataset.unread, acks: acks.map((call) => call.args.delivery) };
  }, ux.beforeEnter);
  ok("Enter opens and reads the row selected by k", enter.id === "run-a/m-nb" && enter.unread === "false" && enter.acks.join(",") === "d-nb", JSON.stringify(enter));

  const emptyStates = await page.evaluate(async () => {
    const view = document.querySelector(".inbox-view:not([hidden])");
    const state = window.__INBOX__;
    const nonempty = state.snapshot;
    const tab = (name) => view.querySelector(`.inbox-tab[data-inbox-tab="${name}"]`).click();
    const empty = () => view.querySelector(".inbox-list .inbox-empty-message")?.textContent ?? "";
    const retry = () => view.querySelector('[data-inbox-act="retry"]');
    const unread = view.querySelector(".inbox-unread-switch");
    tab("handoff");
    const filtered = empty();
    unread.click();
    const unreadFiltered = empty();
    unread.click();
    tab("notice");
    state.failRead = true;
    await refreshInbox();
    const error = {
      text: empty(), retry: retry()?.checkVisibility(), rows: view.querySelectorAll(".inbox-row").length,
      preview: view.querySelector(".inbox-detail").checkVisibility(),
    };
    const asks = state.asks;
    state.failRead = false;
    state.snapshot = { items: [], counts: { all: 0, question: 0, handoff: 0, blocked: 0, notice: 0, waiting: 0 } };
    retry()?.click();
    await new Promise((done) => requestAnimationFrame(done));
    const recovered = { text: empty(), retry: retry()?.checkVisibility(), asks: state.asks - asks };
    state.snapshot = nonempty;
    await refreshInbox();
    return { filtered, unreadFiltered, error, recovered };
  });
  ok("an empty category does not claim there are no unread letters when the switch is off",
    emptyStates.filtered === "현재 분류에 편지가 없습니다." && emptyStates.unreadFiltered === "안 읽은 편지가 없습니다.", JSON.stringify(emptyStates));
  ok("a failed read clears stale rows and preview and offers a retry",
    emptyStates.error.text.includes("읽지 못했습니다") && emptyStates.error.retry && emptyStates.error.rows === 0 && !emptyStates.error.preview, JSON.stringify(emptyStates));
  ok("retrying a failed read can recover to the all-clear message",
    emptyStates.recovered.asks > 0 && emptyStates.recovered.text.includes("지금 당신을 기다리는 것이 없습니다") && !emptyStates.recovered.retry, JSON.stringify(emptyStates));

  const narrow = await page.evaluate(() => {
    const view = document.querySelector(".inbox-view:not([hidden])");
    view.style.width = "520px";
    view.style.height = "420px";
    view.querySelector('.inbox-tab[data-inbox-tab="all"]').click();
    view.querySelector('.inbox-row[data-id="run-a/m-qb"]').click();
    const reading = view.querySelector(".inbox-detail-reading");
    const body = reading.querySelector(".inbox-pv-body");
    body.hidden = false;
    body.textContent = "편지 내용\n".repeat(100);
    const list = view.querySelector(".inbox-list");
    const preview = view.querySelector(".inbox-preview");
    const actions = view.querySelector(".inbox-actions");
    const previewRect = preview.getBoundingClientRect();
    const actionRect = actions.getBoundingClientRect();
    const seen = {
      stacked: list.getBoundingClientRect().bottom <= previewRect.top,
      outerScroll: getComputedStyle(view).overflowY,
      listScroll: getComputedStyle(list).overflowY,
      readingScroll: getComputedStyle(reading).overflowY,
      readingOverflows: reading.clientHeight > 0 && reading.scrollHeight > reading.clientHeight,
      actionsFit: actionRect.height > 0 && actionRect.top >= previewRect.top && actionRect.bottom <= previewRect.bottom,
    };
    view.style.removeProperty("width");
    view.style.removeProperty("height");
    paintInboxViews();
    return seen;
  });
  ok("a narrow Inbox scrolls the list and reading area separately and keeps actions in view",
    narrow.stacked && narrow.outerScroll === "hidden" && narrow.listScroll === "auto" && narrow.readingScroll === "auto"
      && narrow.readingOverflows && narrow.actionsFit, JSON.stringify(narrow));

  // The 「주의 필요」 chord opens the page on its 막힘 tab (draft Q2: absorbed, not kept beside it).
  const chord = await page.evaluate(() => {
    document.querySelector('.inbox-view:not([hidden]) .inbox-tab[data-inbox-tab="all"]').click();
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "A", ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true }));
    const pressed = document.querySelector('.inbox-view:not([hidden]) .inbox-tab[aria-pressed="true"]');
    return { tab: pressed?.dataset.inboxTab ?? null };
  });
  ok("the 주의 필요 chord opens the inbox on 막힘", chord.tab === "blocked", JSON.stringify(chord));

  // 100 letters, median of nine. Gated: the worst case, where every letter's words changed
  // (a minute turned, or the ledger moved them all). Reported: the steady repaint, where the
  // keyed rows are reused as they stand.
  const timings = await page.evaluate(({ rows, runs }) => {
    const base = inboxSnapshot.items;
    const bulk = Array.from({ length: rows }, (_, index) => {
      const source = base[index % base.length];
      return { ...source, id: `${source.id}#${index}` };
    });
    inboxSnapshot = { items: bulk, counts: { all: rows, question: rows, handoff: 0, blocked: 0, notice: 0, waiting: rows } };
    document.querySelector('.inbox-view:not([hidden]) .inbox-tab[data-inbox-tab="all"]').click();
    const measure = (before) => {
      const samples = [];
      for (let run = 0; run < runs; run += 1) {
        before(run);
        const started = performance.now();
        paintInboxViews();
        samples.push(performance.now() - started);
      }
      return samples.sort((left, right) => left - right);
    };
    const changed = measure((run) => {
      for (const item of bulk) item.at_ms += 1 + run;
    });
    const steady = measure(() => {});
    return { changed, steady };
  }, { rows: PAINT_ROWS, runs: PAINT_RUNS });
  const middle = (samples) => samples[Math.floor(samples.length / 2)];
  const median = middle(timings.changed);
  ok(`${PAINT_ROWS} letters, every word rewritten, paint in ${PAINT_BUDGET_MS} ms or less (median of ${PAINT_RUNS})`, median <= PAINT_BUDGET_MS, `median=${median.toFixed(2)}ms`);
  if (process.env.INBOX_REPORT === "1") {
    console.log(
      `INBOX_REPORT screens=${crossed} paint_rows=${PAINT_ROWS} rewritten_ms_median=${median.toFixed(2)} rewritten_ms_max=${timings.changed.at(-1).toFixed(2)} steady_ms_median=${middle(timings.steady).toFixed(2)}`,
    );
  }
  // The status bar's line is a door too: from any tab, pressing it opens this page (11-23).
  const owedDoor = await page.evaluate(() => {
    document.getElementById("nav-agents").click();
    const away = activeTabId;
    document.getElementById("sb-owed").click();
    return { away, back: activeTabId };
  });
  ok("the status bar's 「답할 일」 opens the inbox from wherever the window stood", owedDoor.away !== "inbox" && owedDoor.back === "inbox", JSON.stringify(owedDoor));

  const readFixture = (suffix) => {
    const now = Date.now();
    const { items, counts } = inboxFixture(now);
    const notice = items.find((one) => one.id === "run-a/m-n1");
    items.push({
      ...notice,
      id: "run-a/m-old",
      at_ms: now - 2 * 86_400_000,
      letter: { ...notice.letter, id: "m-old", delivery_id: `d-old-${suffix}`, batch: 1 },
    });
    items.push({
      id: "pane:term:9@1",
      tab: "notice",
      what: "pane_finished",
      run: null,
      project: "acme-web",
      at_ms: now - 3 * MINUTE,
      seat: false,
      pane: { pane: "term:9", agent: "zo", worktree: "/Users/dev/acme-web", waiting: "done", since_ms: now - 3 * MINUTE },
    });
    return {
      items: items.map((one) => ({
        ...one,
        id: `${one.id}-${suffix}`,
        ...(one.letter?.delivery_id ? { letter: { ...one.letter, delivery_id: `${one.letter.delivery_id}-${suffix}` } } : {}),
      })),
      counts: { ...counts, all: counts.all + 2, notice: counts.notice + 2 },
    };
  };
  await page.reload();
  await page.waitForFunction(() => typeof BOUND !== "undefined" && BOUND.size > 0);
  await setSnapshot(readFixture("bulk"));
  const readAll = await page.evaluate(() => {
    document.getElementById("nav-inbox").click();
    const view = document.querySelector(".inbox-view:not([hidden])");
    const tab = (name) => view.querySelector(`.inbox-tab[data-inbox-tab="${name}"]`).click();
    const rows = () => [...view.querySelectorAll(".inbox-row")];
    window.__INBOX__.calls.length = 0;
    tab("notice");
    const button = view.querySelector(".inbox-read-all");
    const before = !button.disabled && rows().some((row) => row.dataset.unread === "true");
    button.click();
    const after = rows().map((row) => row.dataset.unread);
    const disabled = button.disabled;
    view.querySelector(".inbox-fold-btn").click();
    const folded = rows().find((row) => row.dataset.id === "run-a/m-old-bulk")?.dataset.unread;
    tab("question");
    return { before, after, disabled, folded, otherTab: rows().every((row) => row.dataset.unread === "true"),
      acks: window.__INBOX__.calls.filter((call) => call.name === "desk_ack").map((call) => call.args.delivery),
      clears: window.__INBOX__.calls.filter((call) => call.name === "clear_finish_mark").map((call) => call.args.pane) };
  });
  ok("Mark all read marks visible rows, clears finished panes, acks complete visible notice batches, and disables itself",
    readAll.before && readAll.after.length === 4 && readAll.after.every((state) => state === "false") && readAll.disabled
      && JSON.stringify(readAll.acks) === JSON.stringify(["d-n-bulk"])
      && JSON.stringify(readAll.clears) === JSON.stringify(["term:9"]),
    JSON.stringify(readAll));
  ok("Mark all read skips folded notices and other tabs", readAll.folded === "true" && readAll.otherTab, JSON.stringify(readAll));

  await page.reload();
  await page.waitForFunction(() => typeof BOUND !== "undefined" && BOUND.size > 0);
  await setSnapshot(readFixture("auto"));
  const autoRead = await page.evaluate(() => {
    document.getElementById("nav-inbox").click();
    const view = document.querySelector(".inbox-view:not([hidden])");
    const tab = (name) => view.querySelector(`.inbox-tab[data-inbox-tab="${name}"]`).click();
    const row = () => view.querySelector('.inbox-row[aria-selected="true"]');
    const selection = () => [row()?.dataset.id, row()?.dataset.unread];
    const key = (key) => row().dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
    const toggle = view.querySelector(".inbox-auto-read-switch");
    const unread = view.querySelector(".inbox-unread-switch");
    window.__INBOX__.calls.length = 0;
    tab("notice");
    key("j");
    const before = { checked: toggle.getAttribute("aria-checked"), row: selection() };
    toggle.click();
    const enabled = { checked: toggle.getAttribute("aria-checked"), row: selection() };
    const acksAfterOne = window.__INBOX__.calls.filter((call) => call.name === "desk_ack").length;
    key("j");
    const forward = selection();
    key("j");
    const finished = selection();
    key("k");
    key("k");
    key("k");
    const back = selection();
    const acksAfterBatch = window.__INBOX__.calls.filter((call) => call.name === "desk_ack").map((call) => call.args.delivery);
    const clearsAfterAuto = window.__INBOX__.calls.filter((call) => call.name === "clear_finish_mark").map((call) => call.args.pane);
    tab("question");
    const initial = selection();
    key("ArrowDown");
    const arrow = selection();
    unread.click();
    paintInboxViews();
    const filtered = { rows: [...view.querySelectorAll(".inbox-row")].map((row) => row.dataset.unread),
      preview: view.querySelector(".inbox-detail").checkVisibility() };
    return { before, enabled, acksAfterOne, forward, finished, back, acksAfterBatch, clearsAfterAuto, initial, arrow, filtered,
      saved: localStorage.getItem("zerocode.inbox.autoRead") };
  });
  ok("Auto-read starts off and enabling it immediately reads the current preview",
    autoRead.before.checked === "false" && autoRead.before.row.join() === "run-a/m-n3-auto,true"
      && autoRead.enabled.checked === "true" && autoRead.enabled.row.join() === "run-a/m-n3-auto,false"
      && autoRead.acksAfterOne === 0, JSON.stringify(autoRead));
  ok("Auto-read clears finished panes and acks a notice batch once all its letters are explicitly previewed with j/k",
    autoRead.forward.join() === "landing:run-a:2-auto,false"
      && autoRead.finished.join() === "pane:term:9@1-auto,false"
      && autoRead.back.join() === "run-a/m-n1-auto,false"
      && JSON.stringify(autoRead.acksAfterBatch) === JSON.stringify(["d-n-auto"])
      && JSON.stringify(autoRead.clearsAfterAuto) === JSON.stringify(["term:9"]),
    JSON.stringify(autoRead));
  ok("Auto-read marks the initial preview and the next arrow selection",
    autoRead.initial.join() === "run-b/m-q3-auto,false" && autoRead.arrow.join() === "run-a/m-q2-auto,false", JSON.stringify(autoRead));
  ok("Auto-read keeps the preview without reading the rest of the unread list",
    autoRead.filtered.preview && autoRead.filtered.rows.join() === "true", JSON.stringify(autoRead));

  await page.reload();
  await page.waitForFunction(() => typeof BOUND !== "undefined" && BOUND.size > 0);
  await setSnapshot(readFixture("auto"));
  const reloaded = await page.evaluate(async () => {
    document.getElementById("nav-inbox").click();
    const view = document.querySelector(".inbox-view:not([hidden])");
    const toggle = view.querySelector(".inbox-auto-read-switch");
    const button = view.querySelector(".inbox-read-all");
    const checked = toggle.getAttribute("aria-checked");
    toggle.click();
    await setLocale("es", { refresh: false, persist: false });
    view.style.width = "320px";
    const tools = view.querySelector(".inbox-tools");
    const bounds = tools.getBoundingClientRect();
    const fits = [...tools.children].every((child) => child.getBoundingClientRect().right <= bounds.right);
    return { checked, off: localStorage.getItem("zerocode.inbox.autoRead"), fits,
      label: toggle.getAttribute("aria-label"), text: button.textContent };
  });
  ok("Auto-read survives a reload and saves the off state",
    autoRead.saved === "true" && reloaded.checked === "true" && reloaded.off === "false", JSON.stringify(reloaded));
  ok("the Spanish Inbox controls fit a 320 px view",
    reloaded.fits && reloaded.label === "Lectura automática" && reloaded.text === "Marcar todo como leído", JSON.stringify(reloaded));

  // Regression for review #2 & #3 decision (m-161874):
  // (다) Auto-read settles rows explicitly chosen via j/k or click, but never
  // settles the initial auto-shown row or unseen rows that fall into slot 0
  // after a settled row disappears on refreshInbox.
  await page.reload();
  await page.waitForFunction(() => typeof BOUND !== "undefined" && BOUND.size > 0);
  const cascadeNow = Date.now();
  const makeFinished = (n, idx) => ({
    id: `pane:term:${n}@1`,
    tab: "notice",
    what: "pane_finished",
    run: null,
    project: "acme-web",
    at_ms: cascadeNow - (idx + 1) * MINUTE,
    seat: false,
    pane: { pane: `term:${n}`, agent: "zo", worktree: "/Users/dev/acme-web", waiting: "done", since_ms: cascadeNow - (idx + 1) * MINUTE },
  });
  await setSnapshot({
    items: [11, 12, 13].map(makeFinished),
    counts: { all: 3, question: 0, handoff: 0, blocked: 0, notice: 3, waiting: 0 },
  });
  const cascade = await page.evaluate(async () => {
    const settleTicks = async () => {
      for (let i = 0; i < 6; i += 1) await new Promise((resolve) => setTimeout(resolve, 20));
    };
    window.__INBOX__.removeOnSettle = true;
    window.__INBOX__.calls.length = 0;
    document.getElementById("nav-inbox").click();
    const view = document.querySelector(".inbox-view:not([hidden])");
    view.querySelector('.inbox-tab[data-inbox-tab="notice"]').click();
    const toggle = view.querySelector(".inbox-auto-read-switch");
    if (toggle.getAttribute("aria-checked") !== "true") toggle.click();
    await settleTicks();
    const clearsOnInitialOpen = window.__INBOX__.calls
      .filter((call) => call.name === "clear_finish_mark")
      .map((call) => call.args.pane);

    // Explicit j moves from term:11 -> term:12: settles term:12 ONLY; fallback
    // to slot 0 (term:11) after refreshInbox must not settle term:11 or term:13.
    const selectedRow = () => view.querySelector('.inbox-row[aria-selected="true"]');
    selectedRow().dispatchEvent(new KeyboardEvent("keydown", { key: "j", bubbles: true, cancelable: true }));
    await settleTicks();
    const afterJ = {
      clears: window.__INBOX__.calls.filter((call) => call.name === "clear_finish_mark").map((call) => call.args.pane),
      remaining: [...view.querySelectorAll(".inbox-row")].map((row) => row.dataset.id),
    };

    // Direct click on term:11 settles term:11 ONLY; fallback to term:13 does not settle term:13.
    view.querySelector('.inbox-row[data-id="pane:term:11@1"]').click();
    await settleTicks();
    const afterClick = {
      clears: window.__INBOX__.calls.filter((call) => call.name === "clear_finish_mark").map((call) => call.args.pane),
      remaining: [...view.querySelectorAll(".inbox-row")].map((row) => row.dataset.id),
    };
    window.__INBOX__.removeOnSettle = false;
    return { clearsOnInitialOpen, afterJ, afterClick };
  });
  ok("Auto-read settles j/k and clicked rows without cascading onto initial or fallback rows",
    cascade.clearsOnInitialOpen.length === 0
      && JSON.stringify(cascade.afterJ.clears) === JSON.stringify(["term:12"])
      && JSON.stringify(cascade.afterJ.remaining) === JSON.stringify(["pane:term:11@1", "pane:term:13@1"])
      && JSON.stringify(cascade.afterClick.clears) === JSON.stringify(["term:12", "term:11"])
      && JSON.stringify(cascade.afterClick.remaining) === JSON.stringify(["pane:term:13@1"]),
    JSON.stringify(cascade));

  // (가) Mark all read settles the visible snapshot once and does not cascade
  // onto rows that become visible after refreshInbox removes the settled rows.
  await page.reload();
  await page.waitForFunction(() => typeof BOUND !== "undefined" && BOUND.size > 0);
  const readAllFixture = readFixture("once");
  await setSnapshot(readAllFixture);
  const readAllOnce = await page.evaluate(async () => {
    const settleTicks = async () => {
      for (let i = 0; i < 6; i += 1) await new Promise((resolve) => setTimeout(resolve, 20));
    };
    window.__INBOX__.removeOnSettle = true;
    window.__INBOX__.calls.length = 0;
    document.getElementById("nav-inbox").click();
    const view = document.querySelector(".inbox-view:not([hidden])");
    view.querySelector('.inbox-tab[data-inbox-tab="notice"]').click();
    const toggle = view.querySelector(".inbox-auto-read-switch");
    if (toggle.getAttribute("aria-checked") !== "true") toggle.click();
    // Inject a newly arrived finished pane after the first clear so refreshInbox
    // reveals a row that was NOT visible when Mark all read was clicked.
    let injected = false;
    window.__INBOX__.onClearFinish = () => {
      if (injected) return;
      injected = true;
      window.__INBOX__.snapshot.items.unshift({
        id: "pane:term:22@1",
        tab: "notice",
        what: "pane_finished",
        run: null,
        project: "acme-web",
        at_ms: Date.now() - 60_000,
        seat: false,
        pane: { pane: "term:22", agent: "zo", worktree: "/Users/dev/acme-web", waiting: "done", since_ms: Date.now() - 60_000 },
      });
      window.__INBOX__.snapshot.counts.all += 1;
      window.__INBOX__.snapshot.counts.notice += 1;
    };
    view.querySelector(".inbox-read-all").click();
    await settleTicks();
    window.__INBOX__.onClearFinish = null;
    window.__INBOX__.removeOnSettle = false;
    const acks = window.__INBOX__.calls.filter((call) => call.name === "desk_ack").map((call) => call.args.delivery);
    const clears = window.__INBOX__.calls.filter((call) => call.name === "clear_finish_mark").map((call) => call.args.pane);
    const remaining = [...view.querySelectorAll(".inbox-row")].map((row) => row.dataset.id);
    return { acks, clears, remaining };
  });
  ok("Mark all read settles only rows visible at click time and never cascades to newly visible rows",
    JSON.stringify(readAllOnce.acks) === JSON.stringify(["d-n-once"])
      && JSON.stringify(readAllOnce.clears) === JSON.stringify(["term:9"])
      && readAllOnce.remaining.includes("pane:term:22@1"),
    JSON.stringify(readAllOnce));

  // (나) Repro A: opening a row that is already marked locally read (e.g. after
  // Mark all read whose finish-mark clear failed) still sends clear_finish_mark.
  await page.evaluate(() => {
    localStorage.removeItem("zerocode.inbox.autoRead");
    localStorage.removeItem("zerocode.inbox.read");
  });
  await page.reload();
  await page.waitForFunction(() => typeof BOUND !== "undefined" && BOUND.size > 0);
  await setSnapshot({
    items: [makeFinished(31, 0)],
    counts: { all: 1, question: 0, handoff: 0, blocked: 0, notice: 1, waiting: 0 },
  });
  const reproA = await page.evaluate(async () => {
    const settleTicks = async () => {
      for (let i = 0; i < 6; i += 1) await new Promise((resolve) => setTimeout(resolve, 20));
    };
    window.__INBOX__.removeOnSettle = true;
    window.__INBOX__.calls.length = 0;
    window.__INBOX__.fail.add("clear_finish_mark:term:31");
    document.getElementById("nav-inbox").click();
    const view = document.querySelector(".inbox-view:not([hidden])");
    view.querySelector('.inbox-tab[data-inbox-tab="notice"]').click();
    view.querySelector(".inbox-read-all").click();
    await settleTicks();
    const rowAfterReadAll = view.querySelector('.inbox-row[data-id="pane:term:31@1"]');
    const unreadAfterReadAll = rowAfterReadAll?.dataset.unread ?? null;
    rowAfterReadAll.click();
    await settleTicks();
    window.__INBOX__.removeOnSettle = false;
    const clears = window.__INBOX__.calls.filter((call) => call.name === "clear_finish_mark").map((call) => call.args.pane);
    const remaining = [...view.querySelectorAll(".inbox-row")].map((row) => row.dataset.id);
    return { unreadAfterReadAll, clears, remaining };
  });
  ok("Repro A: opening an already-read finished pane after Mark all read still sends clear_finish_mark",
    reproA.unreadAfterReadAll === "false"
      && JSON.stringify(reproA.clears) === JSON.stringify(["term:31", "term:31"])
      && reproA.remaining.length === 0,
    JSON.stringify(reproA));
  await page.close();
}
