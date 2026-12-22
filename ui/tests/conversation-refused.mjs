import { foldConversations, openWindowTestPage } from "./window-boot.mjs";
import { openPaneConversation, standZo } from "./conversation-parity.mjs";

const LIMIT = 16 * 1024;
const LONG = Array.from({ length: 2000 }, (_, at) => `line ${at}`).join("\n").padEnd(LIMIT + 50, "x");
const seated = (turns) => turns.map((turn, message_index) => ({ ...turn, message_index, session_id: "refused-session" }));
const ask = (text) => ({ role: "user", text });
const refused = (text, api_error) => ({ role: "assistant", text, api_error });

/* The CLI's own error where the answer goes is no answer, and a tool's words cut on their way to the page say so
 * (2026-12-22, window artifact p-bd96c1f016579448). */
export async function testConversationRefused(browser, origin, ok) {
  const { page, faults } = await openWindowTestPage(browser, origin);
  try {
    await standZo(page);
    await openPaneConversation(page, seated([
      ask("시험해줘."), refused("Login expired · Please run /login", "authentication_failed"),
      ask("다시."), refused("API Error: Overloaded", "server_error"),
      ask("출력을 보여줘."),
      { role: "tool", text: "Bash long", tool: { call_id: "l", name: "Bash", kind: "bash", input: "long" } },
      { role: "tool_result", text: `${LONG.slice(0, LIMIT)}…`, tool: { call_id: "l", is_error: false } },
      { role: "tool", text: "Bash short", tool: { call_id: "s", name: "Bash", kind: "bash", input: "short" } },
      { role: "tool_result", text: "Compiling…", tool: { call_id: "s", is_error: false } },
      { role: "assistant", text: "You've hit your session limit 라는 문장을 찾았습니다." },
      ask("이어서."), refused("You've hit your session limit · resets 7:30pm", "rate_limit"),
    ]));
    await foldConversations(page);
    const seen = await page.evaluate(async () => {
      const term = activePaneOf(currentTab());
      hookStates.set(term, "done");
      paintPaneChat(term);
      await window.__PAINTED__();
      const rows = [...document.querySelectorAll(".pane-chat .helper-turns > .is-assistant")].map((row) => ({
        head: row.querySelector(":scope > .helper-refused")?.textContent ?? null,
        said: row.querySelector(".helper-said").textContent.trim(),
        ink: row.querySelector(":scope > .helper-refused b") && getComputedStyle(row.querySelector(":scope > .helper-refused b")).color,
      }));
      const probe = document.createElement("span");
      probe.style.color = "var(--signal-halt-ink)";
      document.body.appendChild(probe);
      const halt = getComputedStyle(probe).color;
      probe.remove();
      return { rows, halt, summary: chatSessionSummary(paneChats.get(term).run) };
    });
    const [login, server, answer, limit] = seen.rows;
    ok("An expired login says the answer failed and how to go on, over the CLI's own words",
      login?.head?.includes("로그인 만료") && login.head.includes("터미널에서 다시 로그인") && login.said.includes("Please run /login"), JSON.stringify(login));
    ok("A usage limit says so and what can be done", limit?.head?.includes("사용량 한도") && limit.said.includes("resets 7:30pm"), JSON.stringify(limit));
    ok("Any other refusal still says it failed", server?.head?.includes("답변 실패"), JSON.stringify(server));
    ok("An answer that only quotes the limit's sentence stays an answer", answer?.head === null, JSON.stringify(answer));
    ok("The state stands in words and in the failure's ink", limit?.ink === seen.halt, JSON.stringify([limit?.ink, seen.halt]));
    ok("The summary says the last answer failed", seen.summary.startsWith("답변 실패"), seen.summary);

    const cut = await page.evaluate(async () => {
      const list = document.querySelector(".pane-chat .helper-turns");
      const pill = [...list.querySelectorAll(":scope > .helper-group")].find((group) => group.__members.some((turn) => turn.tool?.call_id === "l"));
      openActivityPill(pill, true);
      for (const row of pill.querySelectorAll("details.is-tool")) row.open = true;
      await window.__PAINTED__();
      return [...pill.querySelectorAll(".is-tool .helper-tool-well:not([hidden])")].map((well) => well.querySelector(".helper-tool-cut:not([hidden])")?.textContent ?? null);
    });
    ok("A tool's words cut on their way here say how much stands and that a copy takes no more; words that only end in an ellipsis do not",
      cut.length === 4 && cut.filter(Boolean).length === 1 && cut[1]?.includes("16,384") && cut[1].includes("복사"), JSON.stringify(cut));
    ok("The page made no fault", faults.length === 0, faults.join("\n"));
  } finally {
    await page.close();
  }
}
