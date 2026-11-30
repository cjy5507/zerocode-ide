/* A conversation that stands before the agent catalog answers still gets its chips (t-136395).
 *
 * The boot asks for the catalog (`list_agents`) only once the tabs are back and the stored browser tabs have opened
 * (`restoreBrowserTabs`, then `refreshAgents`). The conversation in front is woken inside that restore, and its agent's
 * first report — the SessionStart a resumed Claude or zo conversation sends as it starts — stands its page. A composer
 * built then found no catalog row: it wore no agent, effort, mode or context chip for the pane's life, Shift+Tab did
 * nothing, and the stop sent Ctrl+C instead of the agent's own key.
 *
 * The scene is that boot with its order held rather than raced: the backend stands before the window boots, the
 * workspace in front stores one tab of two panes — a Claude conversation and one of an agent this machine does not
 * have — each agent reports as its wake answers, and the catalog's answer waits until both composers stand. Then the
 * catalog answers. Every path and id is synthetic. */
import { openWindowTestPage } from "./window-boot.mjs";

const FRONT = "/tmp/zerocode-window-test";
const SESSIONS = { claude: "13639500-0000-4000-8000-000000000001", opencode: "13639500-0000-4000-8000-000000000002" };

/* The composer's row when its agent is in the catalog (the `composer-chips` suite reads the same row). */
const CHIPPED_ROW = ["composer-attach-plus", "worker-composer-agent", "worker-composer-effort", "worker-composer-mode",
  "worker-composer-context", "worker-composer-next", "worker-composer-agents", "worker-composer-right"];
/* …and when it is not: no agent chips at all. */
const BARE_ROW = ["composer-attach-plus", "worker-composer-next", "worker-composer-agents", "worker-composer-right"];

/* The backend before the boot: the stored tab, the wakes, each agent's first report, the held catalog. */
function standLateCatalog({ front, sessions }) {
  const scene = (window.__LATE__ = { terms: {}, keys: [], atAnswer: null, answered: false });
  const record = {
    id: 1,
    root: { type: "split", direction: "horizontal", first: { type: "leaf" }, second: { type: "leaf" } },
    agents: Object.fromEntries(Object.entries(sessions).map(([agent, id], at) => [at, { agent, key: "session_id", id }])),
    running: Object.fromEntries(Object.keys(sessions).map((agent, at) => [at, agent])),
    focused: true,
  };
  let nextTerm = 9600;
  window.__ANSWER__.pane_layouts = ({ worktree }) => (worktree === front ? [JSON.parse(JSON.stringify(record))] : []);
  window.__ANSWER__.save_pane_layouts = ({ layouts }) => layouts.map((tab, at) => tab.id ?? 100 + at);
  window.__ANSWER__.standing_pane_worktrees = () => [];
  window.__ANSWER__.stage_layouts = () => null;
  window.__ANSWER__.save_stage_layouts = () => null;
  window.__ANSWER__.default_tabs = () => ({ tabs: [], applied: true });
  window.__ANSWER__.worktree_last_agent = () => null;
  window.__ANSWER__.pane_log = () => ({ found: true, next: 2, turns: [
    { role: "user", text: "어제 하던 일" }, { role: "assistant", text: "끝났습니다." },
  ] });
  window.__ANSWER__.term_key = (args) => {
    scene.keys.push({ term: args?.term ?? null, press: args?.press ?? null, road: args?.road ?? null });
    return null;
  };
  const composerOf = (term) => document.querySelector(`.pane-slot[data-term="${term}"] .pane-chat .worker-composer`);
  // The agent's SessionStart for a resumed conversation: an idle `done` at a session boundary, once its pane stands.
  const report = (term, agent) => {
    if (typeof tabOfTerm !== "function" || !tabOfTerm(term)) {
      setTimeout(() => report(term, agent), 10);
      return;
    }
    const payload = { term, agent, state: "done", event: "SessionStart", session_boundary: true, resumable: true,
      session: { key: "session_id", id: sessions[agent] }, permission_mode: "default" };
    for (const heard of window.__LISTENERS__["hook:agent"] ?? []) heard({ payload });
  };
  window.__ANSWER__.resume_session = (args) => {
    const term = (nextTerm += 1);
    scene.terms[args.agent] = term;
    setTimeout(() => report(term, args.agent), 0);
    return { term, standing: false };
  };
  // Held until both conversations' composers stand — or ten seconds, so a boot that never stands them still ends.
  const real = window.__TAURI__.core.invoke;
  window.__TAURI__.core.invoke = async (command, ...rest) => {
    if (command !== "list_agents") return real(command, ...rest);
    const answer = await real(command, ...rest);
    const end = performance.now() + 10_000;
    const stood = () => Object.keys(sessions).every((agent) => scene.terms[agent] && composerOf(scene.terms[agent]));
    while (!stood() && performance.now() < end) await new Promise((done) => setTimeout(done, 20));
    scene.atAnswer = Object.fromEntries(Object.entries(scene.terms).map(([agent, term]) => [agent, {
      composer: Boolean(composerOf(term)),
      agentChip: Boolean(composerOf(term)?.querySelector(".worker-composer-agent")),
    }]));
    scene.answered = true;
    return answer;
  };
}

export async function testComposerBeforeCatalog(browser, origin, ok) {
  const { page, faults } = await openWindowTestPage(browser, origin, {
    before: (held) => held.addInitScript(
      ({ source, args }) => {
        eval(`(${source})`)(args);
      },
      { source: standLateCatalog.toString(), args: { front: FRONT, sessions: SESSIONS } },
    ),
  });
  try {
    await page.waitForFunction(() => window.__LATE__?.answered === true, null, { timeout: 30_000 });
    // The effect the next checks read, waited for by name; a composer that never gets it ends the wait at the limit.
    await page.waitForFunction(() => {
      const term = window.__LATE__.terms.claude;
      return document.querySelector(`.pane-slot[data-term="${term}"] .pane-chat .worker-composer .worker-composer-agent`);
    }, null, { timeout: 3000 }).catch(() => null);
    const seen = await page.evaluate(async () => {
      const scene = window.__LATE__;
      const pause = (ms) => new Promise((done) => setTimeout(done, ms));
      const composerOf = (term) => document.querySelector(`.pane-slot[data-term="${term}"] .pane-chat .worker-composer`);
      const rowOf = (form) => [...(form?.querySelector(".worker-composer-tools")?.children ?? [])]
        .map((node) => node.className.split(" ").pop());
      const claude = composerOf(scene.terms.claude);
      const other = composerOf(scene.terms.opencode);
      const seen = {
        atAnswer: scene.atAnswer,
        claudeRow: rowOf(claude),
        chipName: claude?.querySelector(".worker-composer-agent .worker-composer-pill-words")?.textContent ?? null,
        otherRow: rowOf(other),
      };
      // Shift+Tab in the box, then the stop of a turn under way.
      const box = claude?.querySelector(".worker-composer-box");
      let from = scene.keys.length;
      const key = new KeyboardEvent("keydown", { key: "Tab", shiftKey: true, bubbles: true, cancelable: true });
      box?.dispatchEvent(key);
      await pause(60);
      seen.shiftTab = { taken: key.defaultPrevented, sent: scene.keys.slice(from) };
      const term = scene.terms.claude;
      for (const heard of window.__LISTENERS__["hook:agent"] ?? []) {
        heard({ payload: { term, agent: "claude", state: "working", event: "UserPromptSubmit", resumable: true,
          session: { key: "session_id", id: paneSessions.get(term)?.session?.id ?? null } } });
      }
      await window.__PAINTED__();
      const send = claude?.querySelector(".worker-composer-send");
      seen.stopFace = Boolean(send?.classList.contains("is-stop"));
      from = scene.keys.length;
      send?.click();
      await pause(60);
      seen.stop = scene.keys.slice(from);
      return seen;
    });
    const same = (left, right) => JSON.stringify(left) === JSON.stringify(right);
    ok(
      "the conversation in front stood before the catalog answered — the boot's own order, held for the scene",
      seen.atAnswer?.claude?.composer === true && seen.atAnswer?.claude?.agentChip === false &&
        seen.atAnswer?.opencode?.composer === true,
      JSON.stringify(seen.atAnswer),
    );
    ok(
      "once the catalog answers, that composer wears the chips its creation would have given it, in the row's order",
      same(seen.claudeRow, CHIPPED_ROW) && seen.chipName === "Claude",
      JSON.stringify({ row: seen.claudeRow, chipName: seen.chipName }),
    );
    ok(
      "and its keys are the CLI's: Shift+Tab steps the permission mode down Claude Code's road, the stop sends Esc and not Ctrl+C",
      seen.shiftTab.taken &&
        same(seen.shiftTab.sent.map((one) => [one.press?.key, one.press?.shift === true, one.road]), [["Tab", true, "permission"]]) &&
        seen.stopFace &&
        same(seen.stop.map((one) => [one.press?.key, one.press?.ctrl === true]), [["Escape", false]]),
      JSON.stringify({ shiftTab: seen.shiftTab, stopFace: seen.stopFace, stop: seen.stop }),
    );
    ok(
      "a conversation of an agent this machine does not have wears no agent chips, before the catalog or after",
      same(seen.otherRow, BARE_ROW),
      JSON.stringify(seen.otherRow),
    );
    ok("the boot raised no page errors", faults.length === 0, faults.join(" | ").slice(0, 600));
  } finally {
    await page.close();
  }
}
