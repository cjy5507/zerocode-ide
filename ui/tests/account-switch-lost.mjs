import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import vm from "node:vm";

/* A pane an account switch closed is said, not left to vanish: which
 * conversation, why, and one press that opens it by the past-conversation
 * door. The notice stands until the person answers it, once per window. */
const source = await readFile(new URL("../shell-status.js", import.meta.url), "utf8");
const start = source.indexOf('listen("account-switch:lost"');
const end = source.indexOf("\n});", start) + "\n});".length;
assert.ok(start >= 0 && end > start, "the window listens for a conversation a switch lost");

function stand({ isPopout = false, tab = { worktree: "/repo/wt", label: "요금표 정리" } } = {}) {
  const shown = [];
  const reopened = [];
  let handler = null;
  vm.runInContext(source.slice(start, end), vm.createContext({
    isPopout,
    t: (_key, fallback, values = {}) => fallback.replace(/\{\{(\w+)\}\}/g, (_, k) => values[k]),
    listen: (_name, fn) => { handler = fn; },
    tabOfTerm: (term) => (term === 4 ? tab : undefined),
    paneTitleOf: () => "",
    tabLabel: (one) => one.label,
    agentName: (id) => id,
    closing: (_note, done) => done(),
    reopenConversationIn: async (...asked) => { reopened.push(asked); },
    document: { createElement: () => ({ addEventListener(_kind, run) { this.press = run; } }) },
    toast: (words, kind, options) => {
      const note = { words, kind, options, extra: [], gone: false };
      note.append = (...nodes) => note.extra.push(...nodes);
      note.remove = () => { note.gone = true; };
      shown.push(note);
      return note;
    },
  }));
  return { shown, reopened, say: (payload) => handler({ payload }) };
}

const session = { key: "session_id", id: "s-1" };
const main = stand();
main.say({ term: 4, agent: "claude", session, why: "no such program" });
main.say({ term: 4, agent: "claude", session, why: null });
const [notStarted, stillRunning] = main.shown;
assert.ok(notStarted.words.includes("요금표 정리") && notStarted.words.includes("no such program"), notStarted.words);
assert.ok(stillRunning.words.includes("요금표 정리") && stillRunning.words.includes("아직 끝나지 않았습니다"), stillRunning.words);
for (const note of main.shown) assert.ok(note.options.sticky && note.kind === "halt", "it leaves before anybody reads it");

notStarted.options.action.run();
assert.deepEqual(JSON.parse(JSON.stringify(main.reopened)), [["/repo/wt", { agent: "claude", session }]]);
assert.ok(notStarted.gone && !stillRunning.gone);
stillRunning.extra[0].press();
assert.ok(stillRunning.gone, "a person who does not want it back can put it away");
assert.equal(main.reopened.length, 1, "putting it away opens nothing");

const homeless = stand({ tab: undefined });
homeless.say({ term: 9, agent: "claude", session, why: null });
assert.ok(homeless.shown[0].words.includes("claude"), "a pane in no tab is said by its agent");
const popout = stand({ isPopout: true });
popout.say({ term: 4, agent: "claude", session, why: null });
assert.equal(popout.shown.length, 0, "a second window says it again");

console.log("account switch lost: passed");
