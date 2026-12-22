import { foldConversations, openWindowTestPage } from "./window-boot.mjs";
import { openPaneConversation, standZo } from "./conversation-parity.mjs";

const COMMAND = "cargo publish -p store --dry-run";
const turns = [
  { role: "user", text: "제목을 정리해줘." },
  { role: "tool", text: "Read a.md", tool: { call_id: "a", name: "Read", kind: "read", input: "a.md" } },
  { role: "tool_result", text: "ok", tool: { call_id: "a", is_error: false } },
  { role: "assistant", text: "정리했습니다." },
  { role: "user", text: "시험하고 내보낼 준비를 해줘." },
  { role: "assistant", text: "먼저 시험을 돌리겠습니다." },
  { role: "tool", text: "Bash cargo test", tool: { call_id: "b", name: "Bash", kind: "bash", input: "cargo test" } },
  { role: "tool_result", text: "error: one test failed", tool: { call_id: "b", is_error: true } },
  { role: "assistant", text: "실패한 시험을 고쳤습니다. 이제 묶음을 확인합니다." },
  { role: "tool", text: "Read Cargo.toml", tool: { call_id: "r", name: "Read", kind: "read", input: "Cargo.toml" } },
  { role: "tool", text: `Bash ${COMMAND}`, tool: { call_id: "c", name: "Bash", kind: "bash", input: COMMAND } },
].map((turn, message_index) => ({ ...turn, message_index, session_id: "ask-session" }));

const read = () => {
  const list = document.querySelector(".pane-chat .helper-turns");
  const last = [...list.querySelectorAll(":scope > .helper-group")].at(-1);
  return {
    said: [...list.querySelectorAll(":scope > .is-assistant")].map((row) => row.querySelector(".helper-said").textContent.trim()),
    answers: list.querySelectorAll(":scope > .is-turn-answer").length,
    folds: list.querySelectorAll(":scope > .helper-group.is-turn-fold").length,
    steps: [...last.querySelectorAll(".helper-group-tail-row:not([hidden])")].map((row) => [...row.children].slice(1).map((cell) => cell.textContent).join(" | ")),
    asked: last.querySelectorAll(".helper-group-tail-row.is-asked").length,
    summary: chatSessionSummary(paneChats.get(activePaneOf(currentTab())).run),
  };
};

/* The turn a question stands in is not over (2026-12-22, window artifact p-bd96c1f016579448). */
export async function testConversationAsk(browser, origin, ok) {
  const { page, faults } = await openWindowTestPage(browser, origin);
  try {
    await standZo(page);
    await openPaneConversation(page, turns);
    await foldConversations(page);
    const report = (payload) => page.evaluate(async (payload) => {
      const term = activePaneOf(currentTab());
      for (const handler of window.__LISTENERS__["hook:agent"] ?? []) handler({ payload: { term, agent: "claude", session: "ask-session", ...payload } });
      paintPaneChat(term);
      await window.__PAINTED__();
    }, payload);

    await report({ state: "working" });
    const working = await page.evaluate(read);
    ok("A turn at work after an earlier failure is summed up as work, not as that failure",
      working.summary.startsWith("작업 중"), working.summary);

    await report({ state: "needs-attention", approval: { tool: "Bash", summary: COMMAND } });
    const asking = await page.evaluate(read);
    ok("While a permission stands, what the agent said in this turn stays on the page and only ended turns are folded",
      asking.said.join() === working.said.join() && asking.said.length === 3 && asking.folds === working.folds, JSON.stringify(asking));
    ok("The open turn's words wear no finished answer's controls", asking.answers === 1, String(asking.answers));
    ok("The step the permission asks about says it waits; a step beside it still runs",
      asking.asked === 1 && asking.steps.at(-1).endsWith("승인 대기") && asking.steps.some((step) => step.includes("Cargo.toml") && step.endsWith("진행 중")), JSON.stringify(asking.steps));
    ok("The summary of an open question outranks the work and the failure", asking.summary.startsWith("응답 대기"), asking.summary);

    await page.locator(".pane-chat .helper-group.is-working > .helper-group-cap").click();
    const opened = await page.evaluate(() => [...document.querySelectorAll(".pane-chat .helper-group.is-working .is-tool.is-asked .helper-step-res")].map((node) => node.textContent));
    ok("Opened, the same step says the same", opened.join() === "승인 대기", JSON.stringify(opened));

    await report({ state: "needs-attention", ask_prompt: { questions: [{ question: "어느 쪽?", header: "길", options: [{ label: "A" }, { label: "B" }], multi: false }] } });
    const questioned = await page.evaluate(read);
    ok("A question keeps its turn open too", questioned.said.length === 3 && questioned.answers === 1, JSON.stringify(questioned));

    await report({ state: "working" });
    const again = await page.evaluate(read);
    ok("Answered, the step runs again and the turn's words are still there", again.asked === 0 && again.said.length === 3 && again.folds === working.folds, JSON.stringify(again));

    await report({ state: "needs-attention", approval: { tool: "Bash", summary: COMMAND } });
    await page.evaluate(async () => { const term = activePaneOf(currentTab()); paneAsks.delete(term); paintPaneChat(term); await window.__PAINTED__(); });
    const between = await page.evaluate(read);
    ok("Between the answer and the program's next word the turn stays open", between.said.length === 3 && between.folds === working.folds && between.summary.startsWith("작업 중"), JSON.stringify(between));

    await report({ state: "done" });
    const done = await page.evaluate(read);
    ok("Ended, the turn folds and its failure is what the summary says",
      done.folds === 2 && done.summary.startsWith("실패 기록 있음"), JSON.stringify(done));
    await report({ state: "needs-attention", approval: { tool: "Bash", summary: "ls" } });
    const helper = await page.evaluate(read);
    ok("A helper's question after the turn ended opens nothing again", helper.answers === done.answers && helper.folds === 2 && helper.steps.length === 0, JSON.stringify(helper));
    ok("The page made no fault", faults.length === 0, faults.join("\n"));
  } finally {
    await page.close();
  }
}
