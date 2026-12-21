import { openWindowTestPage } from "./window-boot.mjs";
import { openHelperConversation, openPaneConversation, standZo } from "./conversation-parity.mjs";

/* Compare the start page with the conversation it opens and the helper page.
 *   WINDOW_SUITES=conversation-surfaces node ui/tests/window.mjs */

const TURNS = [
  { role: "user", text: "세션 복구가 느린 까닭을 찾아 줘." },
  { role: "assistant", text: "`open_session`이 화면 스레드에서 파일을 통째로 읽고 있었습니다." },
];

/* What a page and its box are drawn in, read where they stand, beside the
 * tokens they are owed — read at the same place, so a page that rebinds a
 * token is held to its own value. A page function. */
function readSurface({ page: pageSelector, composer: composerSelector }) {
  const page = document.querySelector(pageSelector);
  const composer = composerSelector ? page?.querySelector(composerSelector) : null;
  const send = composer?.querySelector(".worker-composer-send:not(.is-stop)") ?? null;
  const owed = (host, property, value) => {
    const probe = document.createElement("i");
    probe.style[property] = value;
    host.append(probe);
    const seen = getComputedStyle(probe)[property];
    probe.remove();
    return seen;
  };
  const composerStyle = composer ? getComputedStyle(composer) : null;
  const sendStyle = send ? getComputedStyle(send) : null;
  return {
    agent: page?.dataset.agent ?? null,
    ground: page ? getComputedStyle(page).backgroundColor : null,
    pageGround: page ? owed(page, "backgroundColor", "var(--chat-page-ground)") : null,
    sheet: composerStyle?.backgroundColor ?? null,
    pageSheet: page ? owed(page, "backgroundColor", "var(--chat-page-sheet)") : null,
    edge: composerStyle?.borderTopColor ?? null,
    corner: composerStyle?.borderTopLeftRadius ?? null,
    sendSize: sendStyle ? `${sendStyle.width} ${sendStyle.height}` : null,
    sendGround: sendStyle?.backgroundColor ?? null,
    sendInk: sendStyle?.color ?? null,
    ink: page ? owed(page, "backgroundColor", "var(--ink-chalk)") : null,
    onInk: page ? owed(page, "color", "var(--surface-deck)") : null,
    clay: page ? owed(page, "backgroundColor", "var(--agent-send-claude)") : null,
    onClay: page ? owed(page, "color", "var(--agent-send-ink-claude)") : null,
  };
}

/* A box in focus wears its focus edge and the send eases from one colour to
 * the next: both are read at rest, the focus out of the box. */
const rested = (page) => page.evaluate(async () => {
  document.activeElement?.blur();
  await window.__PAINTED__();
  await new Promise((done) => setTimeout(done, 400));
});

async function startPage(browser, origin, theme, agent) {
  const { page, faults } = await openWindowTestPage(browser, origin);
  await page.setViewportSize({ width: 1440, height: 900 });
  await standZo(page);
  await page.evaluate(({ theme, agent }) => {
    document.documentElement.dataset.theme = theme;
    window.__ANSWER__.agent_models = () => [];
    window.__ANSWER__.agent_effort_ladder = () => [];
    window.__ANSWER__.path_kinds = ({ paths }) => paths.map(() => "file");
    window.__ANSWER__.github_review_states = () => [];
    newChatChoice.agent = agent;
    document.getElementById("chat-list-new").click();
  }, { theme, agent });
  await page.waitForSelector(".newchat-view:not([hidden]) .newchat-box");
  await page.evaluate(() => {
    const box = document.querySelector(".newchat-view:not([hidden]) .newchat-box");
    box.value = "세션 복구가 느린 까닭을 찾아 줘.";
    box.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await rested(page);
  const seen = await page.evaluate(readSurface, { page: ".newchat-view:not([hidden])", composer: ".newchat-composer" });
  await page.close();
  return { seen, faults };
}

async function conversationPage(browser, origin, theme, agent) {
  const { page, faults } = await openWindowTestPage(browser, origin);
  await page.setViewportSize({ width: 1440, height: 900 });
  await standZo(page);
  await page.evaluate((theme) => { document.documentElement.dataset.theme = theme; }, theme);
  await openPaneConversation(page, TURNS, { agent });
  // The agent's turn is over, so the box holds a send and not a stop.
  await page.evaluate(async (agent) => {
    const term = activePaneOf(currentTab());
    paneSessions.set(term, { agent, session: { id: "surfaces-session" } });
    hookStates.set(term, "done");
    await pollHelperPages();
    paintPaneChat(term);
    const box = document.querySelector(".pane-chat .worker-composer-box");
    box.value = "고친 뒤 얼마나 빨라졌어?";
    box.dispatchEvent(new Event("input", { bubbles: true }));
  }, agent);
  await rested(page);
  const seen = await page.evaluate(readSurface, { page: ".pane-chat", composer: ".worker-composer" });
  await page.evaluate(() => {
    const term = activePaneOf(currentTab());
    hookStates.set(term, "working");
    paintPaneChat(term);
  });
  await rested(page);
  const queue = await page.evaluate(() => {
    const button = document.querySelector(".pane-chat .worker-composer-send.is-queue");
    if (!button?.textContent.trim()) return null;
    const style = getComputedStyle(button);
    return { background: style.backgroundColor, text: style.color };
  });
  await page.close();
  return { seen, queue, faults };
}

async function helperPage(browser, origin, theme) {
  const { page, faults } = await openWindowTestPage(browser, origin);
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.evaluate((theme) => { document.documentElement.dataset.theme = theme; }, theme);
  await openHelperConversation(page, TURNS, "done", { agent: "claude" });
  await rested(page);
  const seen = await page.evaluate(readSurface, { page: "#worker-view", composer: null });
  await page.close();
  return { seen, faults };
}

export async function testConversationSurfaces(browser, origin, ok) {
  for (const theme of ["dark", "light"]) {
    const start = await startPage(browser, origin, theme, "zo");
    const talk = await conversationPage(browser, origin, theme, "zo");
    const helper = await helperPage(browser, origin, theme);
    const startClaude = await startPage(browser, origin, theme, "claude");
    const talkClaude = await conversationPage(browser, origin, theme, "claude");
    const said = JSON.stringify({ start: start.seen, talk: talk.seen, helper: helper.seen });

    ok(`surfaces (${theme}): the start page, the conversation and a helper's page wear the conversation's one ground`,
      talk.seen.ground === talk.seen.pageGround && start.seen.ground === talk.seen.ground && helper.seen.ground === talk.seen.ground,
      said);
    ok(`surfaces (${theme}): the box a conversation starts in is the box it goes on in — one sheet, one edge, one corner, one send's size`,
      talk.seen.sheet === talk.seen.pageSheet && start.seen.sheet === talk.seen.sheet && start.seen.edge === talk.seen.edge &&
        start.seen.corner === talk.seen.corner && start.seen.sendSize === talk.seen.sendSize,
      said);
    ok(`surfaces (${theme}): an agent with no colour of its own for the send sends in the window's ink, on both pages`,
      start.seen.agent === "zo" && talk.seen.agent === "zo" &&
        [start.seen, talk.seen].every((one) => one.sendGround === one.ink && one.sendInk === one.onInk),
      said);
    ok(`surfaces (${theme}): Claude's send is Claude's clay with its ivory on it, on both pages`,
      startClaude.seen.agent === "claude" && talkClaude.seen.agent === "claude" &&
        [startClaude.seen, talkClaude.seen].every((one) => one.sendGround === one.clay && one.sendInk === one.onClay && one.clay !== one.ink),
      JSON.stringify({ start: startClaude.seen, talk: talkClaude.seen }));
    ok(`surfaces (${theme}): queue labels keep the high-contrast text pair even on an accented send`,
      [talk, talkClaude].every(({ seen, queue }) => queue?.background === seen.ink && queue?.text === seen.onInk),
      JSON.stringify([talk.queue, talkClaude.queue]));
    const faults = [start, talk, helper, startClaude, talkClaude].flatMap((one) => one.faults);
    ok(`surfaces (${theme}): no page errors`, faults.length === 0, faults.join("\n"));
  }
}
