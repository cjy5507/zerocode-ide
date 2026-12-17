import { isDeepStrictEqual } from "node:util";
import { openWindowTestPage } from "./window-boot.mjs";

/* The zo panes a restart brings back (t-12063).
 *
 * On 2026-09-28 a restart brought back one zo conversation of three. The one
 * the window tried in another workspace died in about a second with nothing on
 * its screen: zo looks a conversation up in the store of the folder it is
 * started in, and the wake started it in whatever workspace was in front at
 * that moment rather than the tab's own — `session not found`, seven times in
 * zo's own log since 09-13, every one a conversation sitting whole in another
 * project's store. The pane that stood in its place was a bare shell, the
 * person typed `zo` into it, and the new conversation took the old one's line
 * in the file.
 *
 * The backend is stubbed with zo's one rule that matters here: a conversation
 * opens only in its own workspace's folder. The folder a wake opens in is the
 * workspace the door names, or — the old road — the window's active root. */
export async function exerciseZoRestore() {
  const settle = (ms = 60) => new Promise((done) => setTimeout(done, ms));
  const A = "/tmp/zo-restore/a";
  const B = "/tmp/zo-restore/b";
  const id = (n) => `session-179000000000${n}-0`;
  // Which workspace's store each conversation is written in.
  const owner = {
    [id(1)]: A, [id(2)]: A, [id(3)]: B, [id(4)]: A,
    "3f1e2d4c-0000-4000-8000-00000000c1a0": A,
    "019a0000-0000-7000-8000-00000000c0de": A,
  };
  const seen = {};
  let activeRoot = B;
  const calls = [];
  const shells = [];
  const saves = [];
  const standing = new Map();
  let nextTerm = 9600;
  const priorAnswers = { ...window.__ANSWER__ };
  const priorWorktree = activeWorktreePath;
  window.__ANSWER__.set_active_worktree = async (args) => {
    await settle(40);
    activeRoot = args.path;
    return null;
  };
  window.__ANSWER__.pane_layouts = () => [];
  window.__ANSWER__.resume_session = (args) => {
    const root = args.worktree ?? activeRoot;
    calls.push({ agent: args.agent, id: args.session.id, key: args.session.key, worktree: args.worktree ?? null, root, rows: args.rows, cols: args.cols });
    if (standing.has(args.session.id)) return { term: standing.get(args.session.id), standing: true };
    if (owner[args.session.id] !== root) {
      throw `the pane exited (code 1) before publishing its events channel — zo: session not found: ${args.session.id}`;
    }
    const term = (nextTerm += 1);
    standing.set(args.session.id, term);
    return { term, standing: false };
  };
  window.__ANSWER__.open_term_tab = (args) => {
    const term = (nextTerm += 1);
    shells.push({ term, notice: args.notice ?? null });
    return term;
  };
  window.__ANSWER__.resume_line = (args) =>
    `${args.worktree ? `cd ${args.worktree} && ` : ""}${args.agent} --resume ${args.session.id}`;
  window.__ANSWER__.save_pane_layouts = (args) => {
    saves.push(JSON.parse(JSON.stringify(args)));
    return null;
  };
  const record = (at, agent, sessionId, focused = false) => ({
    id: at,
    root: { type: "leaf" },
    agents: { 0: { agent, key: "session_id", id: sessionId } },
    running: { 0: agent },
    focused,
  });
  const wakeAll = async (worktree) => {
    for (const tab of tabs.filter((one) => one.worktree === worktree && one.asleep)) await wakeStoredTab(tab);
    await storedWakesSettled(worktree);
  };

  // 1. Two workspaces, three zo panes — A holds two — restored while B is the
  //    workspace in front: every one comes back in its own workspace.
  activeWorktreePath = B;
  await restoreWorktreeLayouts(A, [record(1, "zo", id(1), true), record(2, "zo", id(2))]);
  await wakeAll(A);
  await restoreWorktreeLayouts(B, [record(1, "zo", id(3), true)]);
  await wakeAll(B);
  await settle();
  const first = calls.filter((call) => [id(1), id(2), id(3)].includes(call.id));
  seen.restoredZo = [id(1), id(2), id(3)].filter((one) => standing.has(one)).length;
  seen.eachInItsOwn = first.length === 3 && first.every((call) => call.worktree === owner[call.id]);
  seen.refusedShells = shells.length;

  // 2. A conversation that cannot come back says so in the pane that stands
  //    in for it: zo's own line, and how to go on.
  const lost = "session-1790000000009-0";
  const lostTab = openStoredTab(record(3, "zo", lost), A);
  const shellsBefore = shells.length;
  await mountStoredLayout(lostTab.asleep, A, lostTab);
  const stand = shells[shellsBefore];
  seen.refusedPaneSays = Boolean(
    stand?.notice?.includes("session not found") && stand.notice.includes(`cd ${A} && zo --resume ${lost}`),
  );
  seen.carried = paneSessions.get(stand?.term)?.carriedOnly === true;

  // 3. The person types `zo` into that shell. The new conversation takes the
  //    pane; the one it replaced is kept as owed and named in one line.
  const fresh = "session-1790000000010-0";
  const toastsBefore = document.querySelectorAll(".toast").length;
  const savesBefore = saves.length;
  for (const listener of window.__LISTENERS__["hook:agent"] ?? []) {
    listener({ payload: { term: stand?.term, state: "working", agent: "zo", resumable: true, session: { key: "session_id", id: fresh } } });
  }
  await settle();
  const told = [...document.querySelectorAll(".toast")].slice(toastsBefore).map((note) => note.textContent);
  seen.toldOwed = told.some((said) => said.includes(`cd ${A} && zo --resume ${lost}`));
  persistPaneLayouts(A);
  const lastA = saves.slice(savesBefore).filter((save) => save.worktree === A).at(-1);
  const heldTab = lastA?.layouts?.find((layout) => layout.agents?.[0]?.id === fresh);
  seen.newHeld = Boolean(heldTab);
  seen.owedKept = Boolean(heldTab?.owed?.some((one) => one.id === lost && one.agent === "zo"));

  // 4. One conversation, one process — and two doors on one conversation
  //    (the sidebar row pressed twice while its workspace is still opening)
  //    both land in its own workspace, and only one of them opens it.
  activeRoot = B;
  activeWorktreePath = B;
  const callsBefore = calls.length;
  const known = { agent: "zo", session: { key: "session_id", id: id(4) } };
  // The second press lands after the first has moved the window's word for
  // the workspace in front, and before the backend has moved its root.
  const pressed = reopenConversationIn(A, known);
  await settle(10);
  await Promise.all([pressed, reopenConversationIn(A, known)]);
  await settle();
  const doors = calls.slice(callsBefore).filter((call) => call.id === id(4));
  seen.doors = doors.map((call) => ({ root: call.root, worktree: call.worktree }));
  seen.twoDoorsOneProcess = doors.length >= 1 && doors.every((call) => call.root === A) && standing.has(id(4));

  // 5. Claude and Codex come back on the same road with the same words:
  //    their agent, their session, their grid — and their own workspace.
  activeRoot = B;
  activeWorktreePath = B;
  const claude = "3f1e2d4c-0000-4000-8000-00000000c1a0";
  const codex = "019a0000-0000-7000-8000-00000000c0de";
  const vendorsBefore = calls.length;
  await restoreWorktreeLayouts(A, [record(4, "claude", claude, true), record(5, "codex", codex)]);
  await wakeAll(A);
  await settle();
  const vendors = calls.slice(vendorsBefore);
  seen.vendors = vendors.map((call) => `${call.agent}:${call.key}:${call.worktree}`);
  seen.vendorsBack =
    vendors.length === 2 &&
    vendors.some((call) => call.agent === "claude" && call.id === claude && call.key === "session_id") &&
    vendors.some((call) => call.agent === "codex" && call.id === codex && call.key === "session_id") &&
    vendors.every((call) => call.worktree === A && Number.isInteger(call.rows) && Number.isInteger(call.cols)) &&
    standing.has(claude) && standing.has(codex);

  Object.assign(window.__ANSWER__, priorAnswers);
  for (const key of Object.keys(window.__ANSWER__)) if (!(key in priorAnswers)) delete window.__ANSWER__[key];
  activeWorktreePath = priorWorktree;
  return seen;
}

async function exerciseSplitRestore() {
  const worktree = "/tmp/zo-restore/split";
  const leaf = { type: "leaf" };
  const pair = { type: "split", direction: "horizontal", first: leaf, second: leaf, ratio: 0.6 };
  const wake = (n) => ({ agent: "zo", key: "session_id", id: `session-179000000010${n}-0` });
  const record = {
    id: 17, root: { type: "split", direction: "vertical", first: pair, second: pair, ratio: 0.4 },
    active: 3, expanded: 3, pinned: true, focused: true, owed: [wake(9)],
    agents: { 0: wake(0), 1: wake(1), 2: { ...wake(2), interrupted: true }, 3: wake(3) },
    running: { 0: "zo", 1: "zo", 2: "zo", 3: "zo" },
    titles: { 0: "zero", 1: "one", 2: "two", 3: "three" }, names: { 0: "start", 3: "last" },
  };
  const saves = [];
  const calls = [];
  const leaders = [];
  let retry = false;
  let release;
  const barrier = new Promise((done) => { release = done; });
  window.__ANSWER__.save_pane_layouts = ({ layouts }) => {
    saves.push(structuredClone(layouts.find((one) => one.id === record.id)));
    return layouts.map((one) => one.id);
  };
  window.__ANSWER__.restore_orchestration_workers = ({ leader }) => leaders.push(leader);
  window.__ANSWER__.resume_session = async ({ session, restore, road }) => {
    const at = restore.ordinal;
    calls.push(`${road}:${restore.id}:${at}:${session.id}`);
    if (retry) await barrier;
    if (!retry && at === 1) {
      for (const handler of window.__LISTENERS__["term:exited"] ?? []) handler({ payload: { term: 9700 } });
    }
    if (!retry && at === 2) throw new Error("not available yet");
    return { term: (retry ? 9800 : 9700) + at, standing: false };
  };
  window.__ANSWER__.open_term_tab = () => { throw new Error("no shell this once"); };
  activeWorktreePath = worktree;
  await restoreWorktreeLayouts(worktree, [structuredClone(record)]);
  await storedWakesSettled(worktree);
  const tab = tabs.find((one) => one.worktree === worktree && one.storedId === record.id);
  updateStage();
  setActiveTab(tab.id);
  persistPaneLayouts(worktree);
  await paneSaveSettled(worktree);
  const partial = {
    live: paneLeaves(tab.layout), active: tab.activePane, expanded: tab.expandedPane,
    titles: tab.paneTitles, names: tab.paneNames, saved: saves.at(-1), calls: calls.length,
  };
  retry = true;
  window.__FINISH_SPLIT__ = async () => {
    // A later choice while the first request is waiting owns the keyboard.
    if (tab.expandedPane) togglePaneExpanded(tab, tab.expandedPane);
    if (paneLeaves(tab.layout).includes(9701)) setActivePane(tab, 9701);
    tab.layout.ratio = 0.58;
    setPaneTitle(tab, 9701, "renamed");
    release();
    await storedWakesSettled(worktree);
    persistPaneLayouts(worktree);
    await paneSaveSettled(worktree);
    return {
      partial, record, calls, leaders, live: paneLeaves(tab.layout), active: tab.activePane,
      saved: saves.at(-1), expected: [0, 1, 2, 3, 0, 2].map((at, n) => `${n < 4 ? "visit" : "stage"}:17:${at}:${wake(at).id}`),
    };
  };
  return tab.id;
}

// A retry answers after the person has changed the split. The old layout
// cannot replace the new pane and the delayed conversation is still owed.
async function exerciseEditedSplit() {
  const worktree = "/tmp/zo-restore/edited";
  const record = {
    id: 23, focused: true, active: 0, expanded: 0,
    root: { type: "split", direction: "vertical", first: { type: "leaf" }, second: { type: "leaf" } },
    agents: { 0: { agent: "zo", key: "session_id", id: "session-1790000000123-0" } },
  };
  let release;
  let retries = 0;
  let saved;
  const closed = [];
  window.__ANSWER__.save_pane_layouts = ({ layouts }) => {
    saved = structuredClone(layouts[0]);
    return [record.id];
  };
  window.__ANSWER__.resume_session = ({ road }) => {
    if (road === "visit") throw new Error("not ready");
    retries += 1;
    return new Promise((done) => { release = () => done({ term: 9912, standing: false }); });
  };
  window.__ANSWER__.open_term_tab = ({ restore }) => {
    if (!restore.ordinal) throw new Error("not ready");
    return 9911;
  };
  window.__ANSWER__.close_term = ({ term }) => { closed.push(term); };
  activeWorktreePath = worktree;
  await restoreWorktreeLayouts(worktree, [record]);
  await storedWakesSettled(worktree);
  const tab = currentTab();
  const before = saved;
  window.__EDIT_SPLIT__ = async () => {
    tileTermPane(tab, 9913, {}, "down", true);
    release?.();
    await storedWakesSettled(worktree);
    persistPaneLayouts(worktree);
    await paneSaveSettled(worktree);
    return { before, saved, closed, retries, live: paneLeaves(tab.layout), missing: record.agents[0].id };
  };
  return tab.id;
}

// Each save replaces a whole file. Interrupt each of the three reads in a
// real visit and inspect what the two writers actually handed the backend.
async function testInterruptedVisit(browser, origin, ok) {
  const splitCases = ["during stage", "during file", "during panes", "newer edit", "stage leave", "stage retry", "stage return early",
    "unreadable draft", "empty draft", "early draft", "transient stage", "repeated stage",
    "persistent stage", "persistent stage and panes"];
  const panePicks = ["pane-direct", "pane-during", "pane-after", "pane-success", "pane-refused", "pane-none",
    "pane-newer", "pane-close", "pane-leave", "pane-named", "pane-auto", "pane-remote", "pane-ledger", "pane-background"];
  for (const when of ["after read", "during read", ...splitCases, "pane-down", "pane-once", "pane-later",
    ...panePicks, "leave", "return early", "empty"]) {
    const { page, faults } = await openWindowTestPage(browser, origin);
    try {
      const split = splitCases.includes(when);
      const pick = await page.evaluate(async ({ when, split }) => {
        const A = activeWorktreePath;
        const B = `${A}/wt-b`;
        const paneFailure = when.startsWith("pane-");
        const records = when === "empty" ? [] : [1, 2].map((id) => ({
          id: paneFailure ? id + 40 : id, root: { type: "leaf" }, focused: id === 1, awake: true,
          titles: { 0: `stored-${id}` },
          agents: { 0: { agent: "zo", key: "session_id", id: `session-179000000020${id}-0` } },
        }));
        const test = window.__VISIT__ = { A, B, file: records, saves: [], reads: 0, shells: 0, resumes: [], records };
        const answer = window.__ANSWER__;
        let ready;
        const pending = new Promise((resolve) => { ready = resolve; });
        const hold = () => new Promise((resolve) => { test.release = resolve; ready(); });
        answer.project_catalog = () => [{ name: "visit", path: A, worktrees: [A, B].map((path) => ({
          path, branch: path === A ? "a" : "b", active: path === activeWorktreePath, is_main: path === A,
        })) }];
        answer.set_active_worktree = ({ path }) => path === A ? "a" : "b";
        test.path = paneFailure ? `${B}/previous.txt` : `${B}/readme.txt`;
        test.other = paneFailure ? `${B}/now.txt` : `${B}/notes.txt`;
        test.original = when === "empty draft" ? "" : "only the recovery record has this paragraph";
        test.draft = test.original;
        test.stageWrites = [];
        editingPrefs.editor_auto_save = false;
        answer.file_version = () => 1;
        test.split = split;
        test.stageReads = 0;
        answer.read_text_file = async ({ path }) => {
          if (when.endsWith(" draft") && path === test.path && !test.readable) {
            if (!test.release) await hold();
            throw new Error("cannot read draft source");
          }
          if (["during file", "newer edit"].includes(when) && path === test.path && !test.release) await hold();
          return { text: "read me", version: 1 };
        };
        test.stage = split ? {
          root: { type: "split", direction: "horizontal", first: { type: "leaf" }, second: { type: "leaf" }, ratio: 0.6 },
          groups: [
            { tabs: [], terms: [{ id: 1, at: 0 }], active: 0 },
            { tabs: [{ kind: "file", path: test.path, draft: test.draft }], terms: [{ id: 2, at: 0 }], active: 0 },
          ],
          focused: 1,
        } : { root: { type: "leaf" }, groups: [{ tabs: [{ kind: "file", path: test.path }], active: 0 }], focused: 0 };
        if (paneFailure) {
          test.stage.groups[0].terms = [{ id: 41, at: 0 }, { id: 42, at: 2 }];
          test.stage.groups[0].tabs[0].draft = test.draft;
        }
        if (when.endsWith(" draft")) {
          const group = test.stage.groups[1];
          group.tabs[0].pinned = true;
          group.tabs.push({ kind: "file", path: test.other });
          group.terms[0].at = 1;
          group.active = 1;
          group.recent = [0, 1];
        }
        test.keys = [];
        answer.term_key = ({ term, press }) => test.keys.push([term, press.key]);
        answer.stage_layouts = async ({ worktree }) => {
          if (worktree !== B) return null;
          test.stageReads++;
          const snapshot = structuredClone(test.stage);
          if (when.includes("stage") && !test.release) {
            await hold();
            if (["stage retry", "transient stage", "repeated stage"].includes(when)) throw new Error("stage unavailable");
          } else if (when === "transient stage" || when === "repeated stage") {
            await new Promise((resolve) => { test.retry = resolve; });
            if (when === "repeated stage" && test.stageReads === 2) throw new Error("still unavailable");
          }
          if (when.startsWith("persistent")) throw new Error("stage unavailable");
          return snapshot;
        };
        answer.save_stage_layouts = ({ worktree, layout }) => {
          if (worktree !== B) return;
          test.stage = structuredClone(layout);
          test.stageWrites.push(test.stage);
        };
        if (when === "early draft" || when === "persistent stage") {
          test.panes = new Promise((resolve) => { test.paneRead = resolve; });
        }
        answer.pane_layouts = async ({ worktree }) => {
          if (worktree !== B) return [];
          test.reads++;
          if (when === "persistent stage and panes") throw new Error("panes unavailable");
          const snapshot = structuredClone(test.file);
          if (test.pause) await test.pause();
          if (test.panes && test.reads === 1) await new Promise((resolve) => test.paneRead(resolve));
          if (!test.release) await hold();
          if (paneFailure && !test.readable) throw new Error("panes unavailable");
          return snapshot;
        };
        test.safePanes = () => test.reads === 1 && test.saves.length > 0 && test.saves.every((save) =>
          records.every((record) => save.includes(record.agents[0].id))) && test.saves.at(-1).includes(9931);
        answer.save_pane_layouts = ({ worktree, layouts }) => {
          if (worktree !== B) return [];
          if (paneFailure && !test.readable) test.early = true;
          test.file = structuredClone(layouts).map((one) => ({ ...one, id: one.id ?? test.newId ?? 3 }));
          test.savedIds?.push(test.file.map((one) => one.id).sort());
          test.saves.push(test.file.map((one) => one.agents?.[0]?.id ?? one.terms?.[0]));
          return test.file.map((one) => one.id);
        };
        answer.open_term_tab = () => 9930 + ++test.shells;
        answer.resume_session = ({ session }) => ({ term: 9940 + test.resumes.push(session.id), standing: false });
        test.visit = activateWorktree(B);
        await pending;
        if (paneFailure || when.startsWith("persistent")) {
          const restore = restoreActiveWorktreeTab;
          restoreActiveWorktreeTab = (options) => (test.attempt = restore(options));
        }
        test.navigation = latestNavigation;
        if (when === "newer edit") {
          await openFile(test.path);
          test.draft = "newer typing in the same file";
          editorTyped(currentTab(), test.draft);
        }
        if (test.split && when !== "transient stage") {
          await openTermTab({ door: "terminal" });
          test.picks = [];
          test.activate = setActiveTab;
          setActiveTab = (id) => { test.picks.push(id); test.activate(id); };
        }
        if (when === "transient stage") return null;
        return currentTab().id;
      }, { when, split });
      if (when.endsWith(" draft")) {
        await testDraftRecovery(browser, origin, page, faults, when, ok);
        continue;
      }
      if (when.startsWith("persistent")) {
        await testUnavailableStage(browser, origin, page, faults, when, ok);
        continue;
      }
      if (panePicks.includes(when)) {
        await testPendingPanePick(browser, origin, page, faults, when, ok);
        continue;
      }
      if (when.startsWith("pane-")) {
        await testUnavailablePanes(browser, origin, page, faults, when, ok);
        continue;
      }
      if (when === "transient stage" || when === "repeated stage") {
        await testStageRetry(page, faults, when, ok);
        continue;
      }
      if (!split && when !== "empty") await page.locator(`.tab[data-tab="${pick}"]`).click();
      const seen = await page.evaluate(async (when) => {
        const test = window.__VISIT__;
        const { A, B, records } = test;
        const picked = test.navigation !== latestNavigation;
        if (when === "during read") await openTermTab({ door: "terminal" });
        if (when === "leave" || when === "return early") await activateWorktree(A);
        if (when === "return early") {
          await activateWorktree(B);
          await storedWakesSettled(B);
          const closed = tabs.find((one) => one.worktree === B && one.storedId === 2);
          if (closed) dropTab(closed.id, { closed: true });
          await paneSaveSettled(B);
        }
        const selected = activeTabId;
        const early = test.saves.length;
        const stageEarly = test.stageWrites.length;
        const retry = when.startsWith("stage ");
        if (retry) {
          setActiveTab = test.activate;
          if (when !== "stage retry") await activateWorktree(A);
          if (when === "stage return early") {
            await activateWorktree(B);
            const restored = tabs.find((tab) => tab.path === test.path);
            test.draft = "typed on the return visit";
            if (restored) editorTyped(restored, test.draft);
          }
        }
        test.release();
        await test.visit;
        if (retry && when !== "stage return early") {
          await paneSaveSettled(B);
          test.quiet = !test.stageWrites.length && (when === "stage retry" ? test.safePanes() : !test.saves.length) &&
            activeWorktreePath === (when === "stage retry" ? B : A);
          if (when === "stage retry") await activateWorktree(A);
          await activateWorktree(B);
        }
        await storedWakesSettled(B);
        const kept = selected === activeTabId && activeWorktreePath === (when === "leave" ? A : B);
        if (when === "return early") {
          const ids = tabs.filter((one) => one.worktree === B && one.kind === "term").map((one) => one.storedId);
          return { kept, ids, saved: test.file.map((one) => one.id), reads: test.reads, resumes: test.resumes };
        }
        if (when === "leave") {
          const quiet = !test.shells && !test.resumes.length && !test.saves.length;
          await activateWorktree(B);
          await storedWakesSettled(B);
          return { kept, quiet, reads: test.reads, resumes: test.resumes, shells: test.shells };
        }
        if (when === "after read" || when === "empty") await openTermTab({ door: "terminal" });
        await paneSaveSettled(B);
        const { file, saves } = test;
        const complete = file.length === records.length + 1 && records.every((record) =>
          file.some((one) => one.id === record.id && one.agents?.[0]?.id === record.agents[0].id && !one.focused)) &&
          file.some((one) => one.terms?.[0] === 9931 && one.focused);
        const labels = () => tabs.filter((tab) => tab.worktree === B && tab.asleep).map((tab) => {
          const node = document.querySelector(`.tab[data-tab="${tab.id}"]`);
          return node?.getBoundingClientRect().width && node.textContent.includes(tabLabel(tab)) ? tabLabel(tab) : "missing";
        }).sort();
        const asleep = labels();
        const writes = structuredClone(saves);
        const safe = writes.every((write) => records.every((record) => write.includes(record.agents[0].id)));
        let stage;
        if (test.split) {
          setActiveTab = test.activate;
          const files = tabs.filter((tab) => tab.path === test.path);
          const seated = stageGroups().map((group) => paneTabs(group).map((tab) => tab.storedId ?? tab.kind));
          const saved = (layout) => layout?.root.ratio === 0.6 && layout.groups.length === 2 &&
            layout.groups.flatMap((group) => group.tabs).some((tab) => tab.path === test.path &&
              (tab.draft === test.draft || (when === "stage return early" && tab.draft === test.original))) &&
            layout.groups[1].terms?.some(({ id, at }) => id === 2 && at === 0) &&
            layout.groups[0].terms?.some(({ id, at }) => id === 1 && at === 0);
          const named = test.stageWrites.at(-1);
          const owns = keyboardTarget()?.term === 9931 && document.activeElement === keySink && focusedPane === tabOfTerm(9931).pane;
          const later = `${B}/later.txt`;
          await openFile(later);
          const last = test.stageWrites.at(-1);
          const pane = when === "during panes" ? 1 : 0;
          const fresh = (layout) => layout?.groups[pane].terms?.some(({ id, at }) => id === 3 && at === seated[pane].indexOf(3));
          stage = { stageEarly, picks: test.picks, owns, seated, reads: test.stageReads, quiet: test.quiet,
            dirty: files.length === 1 && files[0].text === "read me" &&
            files[0].draft === test.draft && isDirty(files[0]), named, last,
            safe: test.stageWrites.every(saved) && fresh(named) && named.focused === pane && fresh(last) &&
              last.groups[pane].tabs.some((tab) => tab.path === later) &&
              last.groups.flatMap((group) => group.tabs).some((tab) => tab.draft === test.draft) };
          if (files[0]) dropTab(files[0].id, { closed: true });
          stage.closed = !test.stageWrites.at(-1)?.groups.some((group) => group.tabs.some((tab) => tab.path === test.path));
          setActiveTab(selected);
        }
        await activateWorktree(A);
        await activateWorktree(B);
        await storedWakesSettled(B);
        const back = labels();
        const term = keyboardTarget()?.term;
        const ids = tabs.filter((tab) => tab.worktree === B && tab.kind === "term").map((tab) => tab.storedId).sort();
        for (const tab of tabs.filter((tab) => tab.worktree === B && tab.asleep)) dropTab(tab.id, { closed: true });
        await paneSaveSettled(B);
        const closed = test.file.map((tab) => tab.id);
        dropTab(tabOfTerm(9931).id, { closed: true });
        await paneSaveSettled(B);
        return { stage, picked, kept, early, complete, writes, safe, asleep, back, term, ids, closed, last: test.file.length,
          shells: test.shells, resumes: test.resumes };
      }, when);
      if (when === "return early") {
        ok("a late first read cannot bring back a conversation closed after returning to the workspace",
          seen.kept && seen.reads === 2 && seen.ids.join() === "1" && seen.saved.join() === "1" &&
            seen.resumes.length === 2 && !faults.length, JSON.stringify({ seen, faults }));
        continue;
      }
      if (when === "leave") {
        ok("leaving during the first read keeps the other workspace in front and retries the visit once on return",
          seen.kept && seen.quiet && seen.reads === 2 && new Set(seen.resumes).size === 2 && seen.resumes.length === 2 &&
            !seen.shells && !faults.length, JSON.stringify({ seen, faults }));
        continue;
      }
      const empty = when === "empty";
      if (seen.stage) {
        const stage = seen.stage;
        const order = when === "newer edit" ? [[1, "file", 3], [2]] :
          when === "during panes" ? [[1], [2, "file", 3]] : [[1, 3], [2, "file"]];
        ok(`a terminal opened ${when} keeps the keyboard, the unsaved file and both groups in every stage save`,
          seen.kept && !stage.stageEarly && stage.owns && !stage.picks.length && stage.dirty && stage.safe &&
            stage.closed && stage.quiet !== false && stage.reads === (when.startsWith("stage ") ? 2 : 1) &&
            JSON.stringify(stage.seated) === JSON.stringify(order), JSON.stringify(stage));
      }
      const ids = empty ? "3" : "1,2,3";
      const labels = empty ? "" : "stored-1,stored-2";
      ok(empty ? "an empty first read allows a new terminal to be saved and the last tab to be closed" :
        `a terminal opened ${when} saves the whole set without waking or selecting a stored conversation`,
        (empty || seen.stage || seen.picked) && seen.kept && !seen.early && seen.complete &&
          seen.writes.length > 0 && seen.safe && seen.asleep.join() === labels &&
          seen.back.join() === labels && seen.ids.join() === ids && seen.term === 9931 && seen.shells === 1 &&
          !seen.resumes.length && seen.closed.join() === "3" && !seen.last && !faults.length,
        JSON.stringify({ seen, faults }));
    } finally { await page.close(); }
  }
}

async function testDraftRecovery(browser, origin, page, faults, when, ok) {
  if (when === "early draft") {
    const seen = await page.evaluate(async () => {
      const test = __VISIT__;
      test.release();
      const finish = await test.panes;
      test.readable = true;
      await openFile(test.path);
      const x = currentTab();
      const recovered = x.draft === test.draft && x.pinned;
      editorTyped(x, "before the panes arrived");
      setActiveTab(tabOfTerm(9931).id);
      test.picks.length = 0;
      finish();
      await test.visit;
      await paneSaveSettled(test.B);
      const group = paneTabs(x.pane);
      return { recovered, picks: test.picks, owns: keyboardTarget()?.term === 9931,
        order: group[0] === x && group[1]?.storedId === 2 && group[2]?.path === test.other,
        saved: test.stageWrites.length && test.stageWrites.every((layout) => layout.groups[1].terms[0].at === 1 &&
          layout.groups[1].tabs[0].draft === "before the panes arrived"), stage: test.stage };
    });
    ok("reopening before the pane read completes keeps the intervening terminal between the documents",
      seen.recovered && !seen.picks.length && seen.owns && seen.order && seen.saved && !faults.length, JSON.stringify({ seen, faults }));
    return;
  }
  await page.evaluate(async () => {
    const test = __VISIT__;
    test.release();
    await test.visit;
    await paneSaveSettled(test.B);
    await __PAINTED__();
    const doc = tabs.find((tab) => tab.path === test.other);
    if (doc) editorTyped(doc, "new notes");
  });
  await page.keyboard.press("ArrowDown");
  await page.waitForFunction(() => !stageLayoutTimers.has(__VISIT__.B) && !savingStageLayouts);
  const seen = await page.evaluate(() => {
    const { path, other, B, draft, records, stageWrites, file, keys, picks, resumes, shells, reads } = __VISIT__;
    const docs = tabs.filter((tab) => tab.worktree === B && tab.kind === "file");
    const stages = stageWrites.every((layout) => layout?.root.ratio === 0.6 && layout.focused === 0 &&
      layout.groups.length === 2 && !layout.groups[0].tabs.length && layout.groups[0].terms?.[0].id === 1 &&
      layout.groups[0].terms?.[1].id === 3 && layout.groups[0].terms[1].at === 1 && layout.groups[1].active === 1 &&
      layout.groups[1].tabs.length === 2 && layout.groups[1].tabs[0].path === path &&
      layout.groups[1].tabs[0].draft === draft && layout.groups[1].tabs[0].pinned && layout.groups[1].tabs[1].path === other &&
      layout.groups[1].terms?.[0].id === 2 && layout.groups[1].terms[0].at === 1 && layout.groups[1].recent?.join() === "0,1");
    return { B, path, other, draft, keys, picks, resumes, shells, reads, writes: stageWrites.length, stage: stageWrites.at(-1), file,
      owns: keyboardTarget()?.term === 9931 && document.activeElement === keySink,
      error: [...toastLayer.children].some((note) => note.textContent.includes(path) && note.textContent.includes("cannot read draft source")),
      ready: docs.length === 1 && docs[0].path === other && docs[0].draft === "new notes" && stages &&
        stageWrites.at(-1)?.groups[1].tabs[1]?.draft === "new notes" && file.length === 3 &&
        records.every((record) => file.some((tab) => tab.id === record.id && tab.agents?.[0].id === record.agents[0].id)) &&
        file.some((tab) => tab.id === 3 && tab.focused && tab.terms?.[0] === 9931) };
  });
  ok(`one ${when} leaves the other document editable and both conversations and the new terminal saved`,
    seen.ready && seen.error && seen.writes >= 2 && seen.owns && !seen.picks.length && seen.reads === 1 &&
      !seen.resumes.length && seen.shells === 1 && isDeepStrictEqual(seen.keys, [[9931, "ArrowDown"]]) && !faults.length,
    JSON.stringify({ seen, faults }));
  if (!seen.ready) return;

  if (when === "unreadable draft") {
    const fresh = await openWindowTestPage(browser, origin);
    try {
      const back = await fresh.page.evaluate(async ({ B, path, other, draft, stage, file }) => {
        const answer = __ANSWER__;
        const A = activeWorktreePath;
        const resumes = [];
        let shells = 0;
        answer.project_catalog = () => [{ name: "visit", path: A, worktrees: [A, B].map((path) => ({
          path, branch: path === A ? "a" : "b", active: path === activeWorktreePath, is_main: path === A,
        })) }];
        answer.set_active_worktree = () => "b";
        answer.stage_layouts = () => stage;
        answer.pane_layouts = () => file;
        answer.file_version = () => 1;
        answer.read_text_file = () => ({ text: "different disk text", version: 1 });
        answer.open_term_tab = () => 9900 + ++shells;
        answer.resume_session = ({ session }) => ({ term: 9910 + resumes.push(session.id), standing: false });
        await activateWorktree(B);
        await storedWakesSettled(B);
        const groups = stageGroups().map((pane) => paneTabs(pane).map((tab) => tab.storedId ?? tab.path));
        const x = tabs.find((tab) => tab.path === path);
        const y = tabs.find((tab) => tab.path === other);
        editingPrefs.editor_auto_save = true;
        rescheduleAutoSaves();
        return { groups, resumes, shells, picked: currentTab()?.storedId, drafts: x?.text === "different disk text" &&
          x.draft === draft && x.pinned && y?.draft === "new notes" && isDirty(x) && isDirty(y) &&
          !canAutoSave(x) && !canAutoSave(y) };
      }, seen);
      ok("a new window reads both drafts and the three terminals in order without writing over the changed files",
        back.drafts && back.shells === 1 && back.resumes.length === 2 && new Set(back.resumes).size === 2 &&
          back.picked === 3 && isDeepStrictEqual(back.groups, [[1, 3], [seen.path, 2, seen.other]]) && !fresh.faults.length,
        JSON.stringify({ back, faults: fresh.faults }));
    } finally { await fresh.page.close(); }
  }

  const reopened = await page.evaluate(async () => {
    const test = __VISIT__;
    const { path, draft, B, A, other } = test;
    const writes = [];
    const answer = __ANSWER__;
    answer.write_text_file = ({ text }) => { writes.push(text); return 1; };
    test.readable = true;
    let isolated = true;
    if (draft === "") {
      dropTab(tabs.find((tab) => tab.path === other).id, { closed: true });
      await activateWorktree(A);
      await openFile(path);
      isolated = currentTab()?.draft === "read me" && !isDirty(currentTab());
      await activateWorktree(B);
    }
    let release;
    answer.read_text_file = async () => {
      if (!release) await new Promise((resolve) => { release = resolve; });
      return { text: "changed on disk", version: 1 };
    };
    const late = openFile(path);
    await openFile(path, { preview: true });
    const x = currentTab();
    editingPrefs.editor_auto_save = true;
    scheduleAutoSave(x);
    const saved = () => test.stage.groups.flatMap((group) => group.tabs).filter((tab) => tab.path === path);
    const recovered = x?.path === path && x.text === "changed on disk" && x.draft === draft && x.pinned &&
      x.pane === stageGroups()[1] && paneTabs(x.pane)[0] === x && !x.preview && !x.autoSaveTimer &&
      saved().length === 1 && saved()[0].draft === draft;
    editingPrefs.editor_auto_save = false;
    editorTyped(x, "newer edit");
    await saveFile(x);
    const clean = !isDirty(x) && saved().length === 1 && saved()[0].draft === undefined;
    dropTab(x.id, { closed: true });
    release();
    await late;
    return { recovered, clean, writes, isolated, closed: !saved().length && !tabs.some((tab) => tab.path === path) };
  });
  ok(`reopening an ${when} consumes it once; a late read cannot undo a save or close`,
    reopened.recovered && reopened.clean && reopened.isolated && reopened.closed &&
      isDeepStrictEqual(reopened.writes, ["newer edit"]) && !faults.length, JSON.stringify({ reopened, faults }));
}

async function reopenVisit(browser, origin, seen) {
  const fresh = await openWindowTestPage(browser, origin);
  try {
    const back = await fresh.page.evaluate(async ({ B, stage, file, path, other, draft }) => {
      const resumes = [];
      let shells = 0;
      __ANSWER__.stage_layouts = () => stage;
      __ANSWER__.pane_layouts = () => file;
      __ANSWER__.read_text_file = () => ({ text: "disk", version: 1 });
      __ANSWER__.open_term_tab = () => 9970 + ++shells;
      __ANSWER__.resume_session = ({ session }) => ({ term: 9980 + resumes.push(session.id), standing: false });
      activeWorktreePath = B;
      await restoreActiveWorktreeTab();
      await storedWakesSettled(B);
      const doc = tabs.find((tab) => tab.path === path);
      const note = other && tabs.find((tab) => tab.path === other);
      return { shells, resumes, selected: currentTab()?.storedId, draft: doc?.draft === draft && isDirty(doc),
        note: note?.draft === "typed now" && isDirty(note),
        groups: stageGroups().map((pane) => paneTabs(pane).map((tab) => tab.storedId ?? tab.path)) };
    }, seen);
    return { ...back, faults: fresh.faults };
  } finally { await fresh.page.close(); }
}

// Typing starts the read. Select the same unsaved terminal on either side of
// its rejection, without another edit to trigger the missing save for us.
async function testPendingPanePick(browser, origin, page, faults, when, ok) {
  const id = await page.evaluate(async (when) => {
    const test = __VISIT__;
    test.release();
    await test.visit;
    test.newId = 83;
    test.savedIds = [];
    __ANSWER__.open_term_tab = () => 9500 + ++test.shells;
    await openTermTab({ door: "terminal" });
    await test.attempt;
    await openFile(test.other);
    await test.attempt;
    const started = new Promise((ready) => {
      test.pause = () => new Promise((resolve, reject) => {
        delete test.pause;
        test.finish = () => when === "pane-success" ? resolve() : reject(new Error("panes unavailable"));
        ready();
      });
    });
    test.before = test.reads;
    editorTyped(currentTab(), "typed now");
    test.readable = when !== "pane-refused";
    let tab = tabOfTerm(9501);
    if (when === "pane-direct") setActiveTab(tab.id);
    await started;
    test.blocked = test.attempt;
    if (when === "pane-named") tab.storedId = 83;
    if (when === "pane-background") answeringBackendEvent("refresh", () => setActiveTab(tab.id));
    if (when === "pane-auto") await openTermTab({ door: "terminal" });
    if (when === "pane-remote" || when === "pane-ledger") {
      const extra = when === "pane-remote" ? { remoteHost: "example.test" } : { ledgerManaged: true };
      tab = mountTermTab(9502, extra, { focus: false, placement: "tab" });
    }
    if (when === "pane-after") {
      test.finish();
      await test.blocked;
      test.early ||= test.saves.length > 0;
    }
    return tab.id;
  }, when);
  if (!["pane-direct", "pane-none", "pane-auto", "pane-background"].includes(when)) {
    await page.locator(`.tab[data-tab="${id}"]`).click();
  }
  await page.evaluate(async (when) => {
    const test = __VISIT__;
    if (when === "pane-newer") setActiveTab(tabs.find((tab) => tab.path === test.other).id);
    if (when === "pane-close") dropTab(tabOfTerm(9501).id, { closed: true });
    if (when === "pane-leave") {
      for (const doc of tabs.filter(isDirty)) dropTab(doc.id, { closed: true });
      await activateWorktree(test.A);
    }
    test.chosen = activeTabId;
    if (when !== "pane-after") {
      test.early ||= test.reads !== test.before + 1 || test.saves.length > 0;
      test.finish();
      await test.blocked;
    }
    await test.attempt;
    await paneSaveSettled(test.B);
  }, when);
  await page.waitForFunction(() => !stageLayoutTimers.has(__VISIT__.B) && !savingStageLayouts);
  const selected = ["pane-direct", "pane-during", "pane-after", "pane-success", "pane-refused"].includes(when);
  if (selected) await page.keyboard.press("ArrowDown");
  const seen = await page.evaluate(() => {
    const { B, stage, file, path, other, draft, stageReads, reads, before, early, keys, saves, resumes, shells, records,
      savedIds, chosen } = __VISIT__;
    return { B, stage, file, path, other, draft, stageReads, reads, before, early, keys, saves, resumes, shells, savedIds,
      kept: activeTabId === chosen, active: activeWorktreePath, closed: !tabOfTerm(9501),
      owns: keyboardTarget()?.term === 9501 && document.activeElement === keySink,
      complete: saves.length > 0 && saves.every((save) => save.length === 3 && save.includes(9501) &&
        records.every((record) => save.includes(record.agents[0].id))) };
  });
  const saved = selected && when !== "pane-refused";
  const retried = selected && when !== "pane-success";
  ok(`${when}: only a current pick retries a refused pane read once, without taking the keyboard`,
    !seen.early && seen.before === 3 && seen.reads === seen.before + (retried ? 2 : 1) &&
      seen.stageReads === 1 && seen.shells === (when === "pane-auto" ? 2 : 1) && !seen.resumes.length && !faults.length &&
      seen.kept && (seen.active === seen.B) === (when !== "pane-leave") && seen.closed === (when === "pane-close") &&
      (!selected || seen.owns && isDeepStrictEqual(seen.keys, [[9501, "ArrowDown"]])) &&
      (saved ? seen.complete && seen.savedIds.every((ids) => isDeepStrictEqual(ids, [41, 42, 83])) &&
        seen.file.find((tab) => tab.focused)?.id === 83 : !seen.saves.length), JSON.stringify({ seen, faults }));
  if (!saved) return;
  const back = await reopenVisit(browser, origin, seen);
  ok(`${when}: the next window selects the new terminal with both drafts and both stored conversations in order`,
    back.draft && back.note && back.shells === 1 && back.selected === 83 && back.resumes.length === 2 &&
      new Set(back.resumes).size === 2 && isDeepStrictEqual(back.groups, [[41, seen.path, 42, 83, seen.other]]) &&
      !back.faults.length, JSON.stringify(back));
}

async function testUnavailablePanes(browser, origin, page, faults, when, ok) {
  await page.evaluate(async (when) => {
    const test = __VISIT__;
    test.release();
    await test.visit;
    test.first = test.reads;
    test.readable = when === "pane-once";
    await openTermTab({ door: "terminal" });
    await test.attempt;
    await paneSaveSettled(test.B);
    await openFile(test.other);
    await test.attempt;
    test.before = test.reads;
    test.readable = when !== "pane-down";
    editorTyped(currentTab(), "typed now");
    test.afterEdit = test.reads;
    const edit = test.attempt;
    setActiveTab(tabOfTerm(9931).id);
    await edit;
    await test.attempt;
    await paneSaveSettled(test.B);
  }, when);
  await page.waitForFunction(() => !stageLayoutTimers.has(__VISIT__.B) && !savingStageLayouts);
  await page.keyboard.press("ArrowDown");
  const seen = await page.evaluate(() => {
    const { B, stage, file, path, other, draft, stageReads, reads, first, before, early, keys, saves, stageWrites, resumes, shells, records } = __VISIT__;
    return { B, stage, file, path, other, draft, stageReads, reads, first, before, early, keys, saves, stageWrites, resumes, shells,
      afterEdit: __VISIT__.afterEdit,
      safe: stageWrites.length > 0 && stageWrites.every((layout) => {
        const group = layout?.groups[0];
        return group?.tabs[0]?.path === path && group.tabs[0].draft === draft &&
          group.terms?.[0]?.id === 41 && group.terms[0].at === 0 && group.terms[1]?.id === 42 && group.terms[1].at === 2;
      }) && stage.groups[0].tabs[1]?.draft === "typed now",
      complete: saves.length > 0 && saves.every((save) => save.length === 3 && save.includes(9931) &&
        records.every((record) => save.includes(record.agents[0].id))),
      owns: keyboardTarget()?.term === 9931 && document.activeElement === keySink };
  });
  const down = when === "pane-down";
  const once = when === "pane-once";
  ok(`${when}: document saves preserve both terminal positions and only a complete terminal read allows a replacement`,
    seen.safe && !seen.early && seen.stageReads === 1 && seen.first === 1 && seen.before === (once ? 2 : 3) &&
      (down ? seen.afterEdit === 4 && seen.reads === 5 : seen.reads === (once ? 2 : 4)) &&
      (down ? !seen.saves.length : seen.complete) && seen.shells === 1 &&
      !seen.resumes.length && seen.owns && isDeepStrictEqual(seen.keys, [[9931, "ArrowDown"]]) && !faults.length,
    JSON.stringify({ seen, faults }));
  const back = await reopenVisit(browser, origin, seen);
  const order = down ? [41, seen.path, 42, seen.other] : [41, seen.path, 42, 3, seen.other];
  ok(`${when}: a new window gets both drafts and resumes each original conversation exactly once`,
    back.draft && back.note && back.shells === (down ? 0 : 1) && back.resumes.length === 2 && new Set(back.resumes).size === 2 &&
      isDeepStrictEqual(back.groups, [order]) && !back.faults.length, JSON.stringify(back));
}

async function testUnavailableStage(browser, origin, page, faults, when, ok) {
  const both = when === "persistent stage and panes";
  await page.evaluate(async () => {
    const test = __VISIT__;
    const { B } = test;
    // Even an earlier queued snapshot must not replace an unread draft.
    pendingStageLayouts.set(B, null);
    test.release();
    if (test.panes) {
      const finish = await Promise.race([test.panes, test.visit]);
      test.early = test.saves.length + test.stageWrites.length;
      if (typeof finish === "function") finish();
    }
    await test.visit;
    await paneSaveSettled(B);
    await flushStageLayouts();
    test.first = test.stageReads;
    setPaneTitle(currentTab(), 9931, "new terminal");
    await test.attempt;
    await paneSaveSettled(B);
    await flushStageLayouts();
  });
  await page.keyboard.press("ArrowDown");
  const seen = await page.evaluate(() => {
    const { B, path, draft, stage, file, first, early, keys, picks, stageReads, reads, saves, stageWrites, resumes, shells } = __VISIT__;
    const terms = tabs.filter((tab) => tab.worktree === B && tab.kind === "term");
    const ids = terms.map((tab) => tab.storedId).sort();
    return { B, path, draft, stage, file, first, early, keys, picks, stageReads, reads, saves, stageWrites, resumes, shells, ids,
      safe: __VISIT__.safePanes() && saves.every((save) => save.length === 3 && save.includes(9931)) &&
        file.some((tab) => tab.id === 3 && tab.focused && tab.terms?.[0] === 9931 && tab.titles?.[0] === "new terminal") &&
        terms.filter((tab) => tab.asleep && tab.waitForPick).length === 2,
      owns: keyboardTarget()?.term === 9931 && document.activeElement === keySink };
  });
  const held = seen.owns && isDeepStrictEqual(seen.keys, [[9931, "ArrowDown"]]) && !seen.picks.length &&
    seen.first === 1 && seen.stageReads === 2 && !seen.stageWrites.length && !seen.resumes.length && seen.shells === 1 && !faults.length;
  if (both) {
    ok("when neither layout can be read, a new terminal takes the key but neither file is replaced",
      held && seen.reads === 2 && !seen.saves.length && seen.ids.length === 1, JSON.stringify({ seen, faults }));
    return;
  }
  ok("while every stage read fails, only the two old terminals and the new terminal together may be saved",
    held && !seen.early && seen.safe && seen.ids.join() === "1,2,3", JSON.stringify({ seen, faults }));

  const back = await reopenVisit(browser, origin, seen);
  // The unchanged stage has no seat for the new terminal: it opens in the previously focused group.
  ok("a fresh window restores all three terminals once and the untouched draft in its original group",
    back.draft && back.selected === 3 && back.shells === 1 && back.resumes.length === 2 && new Set(back.resumes).size === 2 &&
      isDeepStrictEqual(back.groups, [[1], [2, seen.path, 3]]) && !back.faults.length, JSON.stringify(back));
  if (!seen.safe) return;

  const closed = await page.evaluate(async () => {
    const test = __VISIT__;
    const { B, path, draft } = test;
    const term = (id) => tabs.find((tab) => tab.worktree === B && tab.storedId === id);
    const kept = term(2);
    dropTab(term(1).id, { closed: true });
    await test.attempt;
    await paneSaveSettled(B);
    const quiet = !test.stageWrites.length && test.stageReads === 3;
    __ANSWER__.stage_layouts = () => structuredClone(test.stage);
    setPaneTitle(currentTab(), 9931, "after recovery");
    await test.attempt;
    await paneSaveSettled(B);
    const doc = tabs.find((tab) => tab.path === path);
    return { quiet, reads: test.reads, resumes: test.resumes, picks: test.picks, saved: test.file.map((one) => one.id).sort(),
      kept: !term(1) && term(2) === kept && kept.pane === stageGroups()[1], draft: doc?.draft === draft && isDirty(doc),
      target: keyboardTarget()?.term, writes: test.stageWrites, safe: test.stageWrites.length > 0 && test.stageWrites.every((layout) =>
          layout?.groups[1].tabs[0].draft === draft && layout.groups[1].terms[0].id === 2 &&
          layout.groups[0].terms.length === 1 && layout.groups[0].terms[0].id === 3) };
  });
  ok("document recovery seats the same sleeping terminal without reviving its closed neighbour",
    closed.quiet && closed.kept && closed.draft && closed.safe && closed.target === 9931 &&
      closed.saved.join() === "2,3" && closed.reads === 1 && !closed.resumes.length &&
      !closed.picks.length && !faults.length, JSON.stringify({ closed, faults }));
}

async function testStageRetry(page, faults, when, ok) {
  const started = await page.evaluate(async (when) => {
    const test = __VISIT__;
    const early = !test.saves.length && !test.stageWrites.length;
    test.release();
    await test.visit;
    await paneSaveSettled(test.B);
    const safe = early && !test.stageWrites.length && test.stageReads === 1 &&
      (when === "transient stage" ? !test.saves.length : test.safePanes());
    if (when === "transient stage") await openTermTab({ door: "terminal" });
    else await openFile(test.other);
    if (!test.retry) return { reads: test.stageReads };
    if (when === "repeated stage") {
      test.retry();
      await __PAINTED__();
      if (test.stageWrites.length || !test.safePanes() || test.stageReads !== 2) return { reads: test.stageReads };
      editorTyped(currentTab(), "typing after two failures");
    } else {
      await openFile(test.other);
      editorTyped(currentTab(), "new notes");
    }
    setActiveTab(tabOfTerm(9931).id);
    test.picks = [];
    const pick = setActiveTab;
    setActiveTab = (id) => { test.picks.push(id); pick(id); };
    const ready = safe && !test.stageWrites.length && test.safePanes() && test.stageReads === (when === "transient stage" ? 2 : 3);
    test.retry();
    return { ready, reads: test.stageReads };
  }, when);
  ok(`${when} failure defers document writes and saves only merged terminals until the next change`, started.ready, JSON.stringify(started));
  if (!started.ready) return;
  await page.waitForFunction(() => !pendingPaneVisits.has(__VISIT__.B) && !savingStageLayouts);
  await page.keyboard.press("ArrowDown");
  const seen = await page.evaluate(async (typing) => {
    const { B, path, other, stageWrites, picks, records, draft, keys, reads, stageReads, shells, resumes } = __VISIT__;
    await paneSaveSettled(B);
    const file = __VISIT__.file;
    return { picks, keys, reads, stageReads, shells, resumes, file, stageWrites,
      complete: __VISIT__.safePanes() && stageWrites.length && stageWrites.every((layout) => layout?.groups[1]?.tabs[0]?.path === path &&
        layout.groups[1].tabs[0].draft === draft && layout.groups[0].tabs[0]?.path === other &&
        layout.groups[0].terms?.[0].id === 1 && layout.groups[1].terms?.[0].id === 2 && layout.groups[1].terms[0].at === 0 &&
        layout.groups[0].tabs[0].draft === typing) && tabs.find((tab) => tab.path === other)?.draft === typing &&
        stageWrites.at(-1).groups[0].terms?.some(({ id }) => id === 3) &&
        records.every((record) => file.some((one) => one.agents?.[0].id === record.agents[0].id)) &&
        file.length === 3 && file.some((one) => one.focused && one.terms?.[0] === 9931),
      owns: keyboardTarget()?.term === 9931 && document.activeElement === keySink };
  }, when === "transient stage" ? "new notes" : "typing after two failures");
  ok(`${when} recovery merges typing and stored panes once without changing the keyboard target`,
    seen.complete && seen.owns && !seen.picks.length && !seen.resumes.length && seen.shells === 1 && seen.reads === 1 &&
      seen.stageReads === started.reads && isDeepStrictEqual(seen.keys, [[9931, "ArrowDown"]]) && !faults.length,
    JSON.stringify({ seen, faults }));
}

// Stop the actual read, not a timer. A late viewer must never borrow the
// keyboard, even if the final selection would hide the detour.
async function testLateViewers(browser, origin, ok) {
  for (const when of ["stage", "image", "mdview", "csv", "ipynb", "worktree", "commit", "committed", "leave", "close", "move"]) {
    const { page, faults } = await openWindowTestPage(browser, origin);
    try {
      await page.evaluate((when) => {
        const A = activeWorktreePath;
        const B = `${A}/viewers`;
        const answer = window.__ANSWER__;
        const test = window.__LATE__ = { A, B, keys: [], picks: [], writes: [], diffs: [] };
        const kind = ["stage", "leave", "move"].includes(when) ? "image" : when === "close" ? "csv" : when;
        const ext = { image: "png", mdview: "md", csv: "csv", ipynb: "ipynb" }[kind];
        const path = `${B}/view.${ext}`;
        const viewer = test.viewer = ext ? { kind, path } : { kind: "changes", source: kind,
          area: kind === "worktree" ? "staged" : null, commit: kind === "commit" ? "abc1234" : null, subject: "test" };
        const file = test.file = { kind: "file", path: `${B}/note.txt` };
        // A dirty file asks for a decision on departure. Test the independent
        // save in A without that prompt blocking the switch itself.
        if (when !== "leave") file.draft = "recovered";
        const hold = async (step) => {
          if (!test.release && (when === "stage" ? step === "stage" : step === kind)) {
            await new Promise((resolve) => { test.release = resolve; });
          }
        };
        editingPrefs.editor_auto_save = false;
        keybindingOverrides = {};
        rebuildBound();
        answer.project_catalog = () => [{ name: "visit", path: A, worktrees: [A, B].map((path) => ({
          path, branch: path === A ? "a" : "b", active: path === activeWorktreePath, is_main: path === A,
        })) }];
        answer.set_active_worktree = ({ path }) => path === A ? "a" : "b";
        answer.pane_layouts = () => [];
        answer.save_pane_layouts = ({ layouts }) => layouts.map((tab, i) => tab.id ?? i + 1);
        answer.open_term_tab = () => 9759;
        answer.term_key = ({ term, press }) => test.keys.push([term, press.key]);
        answer.stage_layouts = async ({ worktree }) => {
          if (worktree !== B) return null;
          await hold("stage");
          return { root: { type: "leaf" }, groups: [{ tabs: [file, viewer], active: 1 }], focused: 0 };
        };
        answer.save_stage_layouts = ({ worktree, layout }) => {
          test.writes.push({ worktree, docs: layout?.groups.flatMap((group) => group.tabs) ?? [] });
        };
        answer.read_image_file = async () => {
          await hold("image");
          return { mime: "image/png", bytes: 68, data: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAwMBAYW7muwAAAAASUVORK5CYII=" };
        };
        answer.read_text_file = async (args) => {
          if (args.path === path) await hold(kind);
          return { text: args.path !== path ? "disk" : kind === "ipynb" ? '{"cells":[]}' : "a,b\n1,2", version: 1 };
        };
        const entry = { path: "new.txt", origin: "old.txt", code: "R", staged: true };
        answer.scm_status = async (args) => {
          if (args.uncapped) await hold("worktree");
          return { changed: [entry, { path: "other", code: "??" }], ignored: [] };
        };
        answer.commit_files = async () => { await hold("commit"); return { entries: [entry] }; };
        answer.worktree_committed_diff = async () => {
          await hold("committed");
          return { base_ref: "main", sections: [{ ...entry, lines: [] }] };
        };
        answer.file_diff = answer.commit_file_diff = (args) => { test.diffs.push(args); return { lines: [] }; };
        test.visit = activateWorktree(B, { firstTerminal: false });
      }, when);
      await page.waitForFunction(() => !!__LATE__.release);
      await page.evaluate(async (when) => {
        const test = __LATE__;
        if (when === "leave") {
          await activateWorktree(test.A, { firstTerminal: false });
          await openFile(`${test.A}/typing.txt`);
          editorTyped(currentTab(), "typed in A");
        } else {
          if (when === "close") {
            await openCsv(test.viewer.path);
            dropTab(activeTabId, { closed: true });
          }
          if (when === "committed") {
            scmCompareContext = { base_ref: "new base" };
            diffNotes = [{ file_path: "new note" }];
          }
          await openTermTab({ door: "terminal" });
          if (when === "move") {
            const term = activeTabId;
            await openFile(test.file.path);
            editorTyped(currentTab(), "new typing");
            pinTab(currentTab());
            tabDrag = { id: activeTabId, target: { group: 0, zone: "right" } };
            endTabDrag();
            test.moved = focusedPane;
            setActiveTab(term);
          }
        }
        test.kept = activeTabId;
        const activate = setActiveTab;
        setActiveTab = (id) => { test.picks.push(id); activate(id); };
      }, when);
      if (when === "leave") await page.waitForFunction(() => !stageLayoutTimers.has(__LATE__.A) && !savingStageLayouts);
      await page.evaluate(async () => {
        const test = __LATE__;
        test.saved = test.writes.some(({ worktree, docs }) => worktree === test.A &&
          docs.some((tab) => tab.path === `${test.A}/typing.txt` && tab.draft === "typed in A"));
        test.release();
        await test.visit;
        await paneSaveSettled(test.B);
        await flushStageLayouts();
        await __PAINTED__();
      });
      if (when !== "leave") await page.keyboard.press("ArrowDown");
      const seen = await page.evaluate((when) => {
        const { A, B, file, viewer, keys, picks, kept, saved, writes, moved, diffs } = __LATE__;
        const matches = (tab) => tab.kind === viewer.kind && (viewer.path ? tab.path === viewer.path :
          tab.source === viewer.source && tab.area === viewer.area && tab.commit === viewer.commit);
        const views = tabs.filter(matches);
        const doc = tabs.find((tab) => tab.path === file.path && tab.worktree === B);
        const held = kept === activeTabId && !picks.length;
        const wrong = (tab) => tab.path === file.path || tab.path === viewer.path;
        if (when === "leave") return { held, saved, picks, writes, clean: activeWorktreePath === A &&
          !tabs.some(wrong) && !writes.some(({ worktree, docs }) => worktree === A && docs.some(wrong)) };
        const view = views[0];
        const loaded = viewer.path || (view?.sections.length === 1 && view.sections[0].path === "new.txt" &&
          (viewer.source === "committed" ? view.baseRef === "main" && !diffs.length &&
            scmCompareContext?.base_ref === "new base" && diffNotes[0]?.file_path === "new note" :
            diffs.length === 1 && diffs[0].path === "new.txt" && (viewer.source !== "commit" ||
              (diffs[0].id === viewer.commit && diffs[0].origin === "old.txt" && view.subject === viewer.subject))));
        return { held, picks, keys, diffs, owns: keyboardTarget()?.term === 9759 && document.activeElement === keySink,
          restored: when === "close" ? !views.length : views.length === 1 && view.worktree === B && !!loaded,
          draft: isDirty(doc) && (when === "move" ? doc.draft === "new typing" && doc.pinned && doc.pane === moved &&
            moved !== 0 && stageGroups().includes(moved) : doc.draft === file.draft) };
      }, when);
      const good = when === "leave" ? seen.saved && seen.clean : seen.restored && seen.draft && seen.owns &&
        seen.keys.length === 1 && seen.keys[0][0] === 9759 && seen.keys[0][1] === "ArrowDown";
      ok(when === "leave" ? "A saves typing before B's image returns and never takes B's documents" :
        `late ${when} restore leaves the new terminal selected for the actual key and respects newer documents`,
        good && seen.held && !faults.length, JSON.stringify({ seen, faults }));
    } finally { await page.close(); }
  }
}

async function testComparisonRoundTrip(browser, origin, ok) {
  const commit = "abc2345";
  const subject = "one commit";
  let saved;
  for (const restore of [false, true]) {
    const { page, faults } = await openWindowTestPage(browser, origin);
    try {
      const takeSaves = async () => {
        await page.waitForFunction(() => !savingStageLayouts && !pendingStageLayouts.has(activeWorktreePath) &&
          [...changesLoads.values()].every((load) => !load.busy && !load.queue.length));
        return page.evaluate(() => __COMPARISONS__.writes.splice(0));
      };
      const commitId = await page.evaluate(async ({ restore, saved, commit, subject }) => {
        const answer = window.__ANSWER__;
        const test = window.__COMPARISONS__ = { reads: [], writes: [] };
        answer.save_stage_layouts = (args) => {
          if (args.worktree !== activeWorktreePath) return;
          test.writes.push(structuredClone(args));
          if (test.hold && !test.release) return new Promise((resolve) => { test.release = resolve; });
        };
        answer.scm_status = () => ({ changed: [
          { path: "edit", changed: true, code: " M" }, { path: "stage", staged: true, code: "A " }, { path: "new", code: "??" },
        ] });
        answer.file_diff = () => ({ lines: [] });
        answer.worktree_committed_diff = () => ({ base_ref: "main", sections: [{ path: "branch", lines: [] }] });
        answer.commit_files = ({ id }) => {
          test.reads.push(id);
          return { entries: [{ path: "history", status: "M" }] };
        };
        answer.commit_file_diff = ({ id, path }) => {
          test.reads.push(`${id}:${path}`);
          return { lines: [] };
        };
        if (restore) {
          answer.stage_layouts = ({ worktree }) => worktree === saved.worktree ? saved.layout : null;
          await restoreStageLayout(activeWorktreePath);
        } else {
          await openChangesArea();
          await openChangesArea("changed");
          await openChangesArea("staged");
          pinTab(currentTab());
          await openChangesArea("untracked");
          await openCommitChanges(commit, subject);
          await openCommittedChanges();
        }
        return changesTabId("commit", null, commit);
      }, { restore, saved, commit, subject });
      const before = await takeSaves();
      const pick = page.locator(`.tab[data-tab="${commitId}"]`);
      const selection = ({ layout }) => {
        const group = layout.groups[layout.focused];
        return [group.active, group.recent?.at(-1)];
      };
      if (!restore) {
        // Only the click may save the new selection. A later pin or close would hide a missing write.
        await pick.click();
        const clicks = await takeSaves();
        saved = clicks.at(-1) ?? before.at(-1);
        const live = await page.evaluate(() => currentTab()?.commit);
        ok("clicking a comparison saves its active and recent indices once, never the previous selection",
          live === commit && isDeepStrictEqual(clicks.map(selection), [[4, 4]]) && !faults.length,
          JSON.stringify({ live, writes: clicks.map(selection), faults }));
        const group = saved?.layout?.groups[saved.layout.focused];
        const records = group?.tabs.filter((tab) => tab.kind === "changes");
        ok("the last stage save keeps only Git targets, selection and pin, not diff contents",
          !faults.length && group?.tabs[group.active]?.commit === commit && isDeepStrictEqual(records, [
            { kind: "changes", source: "worktree", area: "staged", pinned: true },
            { kind: "changes", source: "worktree" }, { kind: "changes", source: "worktree", area: "changed" },
            { kind: "changes", source: "worktree", area: "untracked" },
            { kind: "changes", source: "commit", commit, subject }, { kind: "changes", source: "committed" },
          ]), JSON.stringify({ records, active: group?.active, faults }));
        continue;
      }
      const seen = await page.evaluate(() => {
        const views = tabs.filter((tab) => tab.kind === "changes");
        return { reads: __COMPARISONS__.reads, selected: views.indexOf(currentTab()), subject: currentTab()?.subject,
          views: views.map((tab) => [tab.area ?? tab.source, !!tab.pinned, tab.sections.map((section) => section.path)]) };
      });
      ok("a fresh window restores the six comparisons in order and re-reads the selected commit's files and diffs",
        !faults.length && !before.length && seen.selected === 4 && seen.subject === subject && isDeepStrictEqual(seen.reads, [commit, `${commit}:history`]) &&
        isDeepStrictEqual(seen.views, [
          ["staged", true, ["stage"]], ["worktree", false, ["edit", "stage", "new"]], ["changed", false, ["edit"]],
          ["untracked", false, ["new"]], ["commit", false, ["history"]], ["committed", false, ["branch"]],
        ]), JSON.stringify({ seen, writes: before.length, faults }));
      await page.locator(".tab.is-active[data-tab]").click();
      const repeat = await takeSaves();
      await page.evaluate(() => setActiveTab(changesTabId("worktree", "untracked")));
      const direct = await takeSaves();
      ok("reselecting the same tab writes nothing; a direct selection saves once",
        !repeat.length && isDeepStrictEqual(direct.map(selection), [[3, 3]]) && !faults.length,
        JSON.stringify({ repeat: repeat.map(selection), direct: direct.map(selection), faults }));
      await page.evaluate(async () => {
        editingPrefs.editor_auto_save = false;
        __ANSWER__.read_text_file = () => ({ text: "on disk", version: 1 });
        await openFile(`${activeWorktreePath}/draft.txt`);
      });
      const opened = await takeSaves();
      await page.evaluate(() => {
        __COMPARISONS__.hold = true;
        editorTyped(currentTab(), "still typing");
      });
      await page.waitForFunction(() => !!__COMPARISONS__.release);
      await pick.press("Enter");
      await page.evaluate(() => __COMPARISONS__.release());
      const during = await takeSaves();
      const draft = during.at(-1)?.layout.groups[0].tabs[6].draft;
      ok("a keyboard selection made while a draft is saving keeps the draft and the new selection",
        isDeepStrictEqual(during.map(selection), [[6, 6], [4, 4]]) && draft === "still typing" && !faults.length,
        JSON.stringify({ draft, writes: during.map(selection), faults }));
      await page.evaluate(() => dropTab(activeTabId, { closed: true }));
      const closed = await takeSaves();
      ok("opening a file and closing a comparison each save the resulting selection once",
        isDeepStrictEqual(opened.map(selection), [[6, 6]]) && isDeepStrictEqual(closed.map(selection), [[5, 5]]) && !faults.length,
        JSON.stringify({ opened: opened.map(selection), closed: closed.map(selection), faults }));
      const from = await page.locator(".tab.is-active[data-tab]").boundingBox();
      const to = await page.locator('.tab[data-tab^="committed-changes:"]').boundingBox();
      await page.mouse.move(from.x + from.width / 2, from.y + from.height / 2);
      await page.mouse.down();
      await page.mouse.move(to.x + to.width / 4, to.y + to.height / 2, { steps: 6 });
      await page.mouse.up();
      const dragged = await takeSaves();
      ok("dragging the selected file before its neighbour saves the new order",
        isDeepStrictEqual(dragged.map(selection), [[4, 4]]) && dragged[0].layout.groups[0].tabs[4].draft === "still typing" && !faults.length,
        JSON.stringify({ writes: dragged.map(selection), faults }));
    } finally { await page.close(); }
  }
}

async function testRestoredComparisons(browser, origin, ok) {
  const { page, faults } = await openWindowTestPage(browser, origin);
  try {
    const seen = await page.evaluate(async () => {
      const answer = window.__ANSWER__;
      const commit = "abc2345";
      const path = "same.txt";
      const entry = { path, code: "M", staged: true };
      answer.stage_layouts = () => ({ root: { type: "leaf" }, focused: 0, groups: [{ active: 1, tabs: [
        { kind: "changes", source: "worktree", area: "staged" },
        { kind: "changes", source: "commit", commit, subject: "one commit", pinned: true },
        { kind: "changes", source: "committed" },
      ] }] });
      answer.scm_status = () => ({ changed: [entry] });
      answer.commit_files = () => ({ entries: [entry] });
      answer.worktree_committed_diff = () => ({ sections: [{ ...entry, lines: [] }] });
      answer.commit_file_diff = () => ({ lines: [] });
      const diff = (text) => ({ lines: [{ kind: "add", text, old: null, new: 1 }] });
      let release;
      let stale = false;
      answer.file_diff = () => {
        if (!release) return new Promise((resolve) => { release = resolve; });
        stale = currentTab().sections[0].lines !== null;
        return diff("new");
      };
      await restoreStageLayout(activeWorktreePath);
      const selected = currentTab();
      const exact = selected?.commit === commit && selected.pinned && selected.subject === "one commit" &&
        tabs.filter((tab) => tab.kind === "changes").length === 3;
      await openChangesArea("staged");
      const newer = currentTab();
      release(diff("old"));
      await __PAINTED__();
      return { exact, stale, area: newer.area, text: newer.sections[0].lines?.[0].text, active: newer === currentTab() };
    });
    ok("the saved comparison is selected by source and commit; an old diff cannot update its replacement",
      seen.exact && !seen.stale && seen.active && seen.area === "staged" && seen.text === "new" && !faults.length,
      JSON.stringify({ seen, faults }));
  } finally { await page.close(); }
}

/* Sixty stored tabs back on the strip (t-193322). Each tab the restore opened
 * repainted the whole strip, so the open loop painted 1+2+…+60 = 1,830 tab
 * nodes and asked for the watch list sixty times; the set is painted once
 * now, when the loop is done. Counted where the loop ends — the restore seats
 * the set right after it — because the eye put in front and its wake paint
 * the strip again on their own account. */
async function exerciseRestoreBatch() {
  const worktree = "/tmp/zo-restore/batch";
  const count = 60;
  const records = Array.from({ length: count }, (unused, at) => ({
    id: at + 1, root: { type: "leaf" }, titles: { 0: `stored ${at + 1}` },
  }));
  window.__ANSWER__.save_pane_layouts = () => null;
  activeWorktreePath = worktree;
  const paint = paintTabNode;
  const watch = syncWatchedFiles;
  const seat = seatStoredTerms;
  const seen = { count, paints: 0, watches: 0, loop: null };
  paintTabNode = (...args) => {
    seen.paints += 1;
    return paint(...args);
  };
  syncWatchedFiles = () => {
    seen.watches += 1;
    return watch();
  };
  seatStoredTerms = (...args) => {
    seen.loop ??= { paints: seen.paints, watches: seen.watches };
    return seat(...args);
  };
  try {
    await restoreWorktreeLayouts(worktree, records);
    await storedWakesSettled(worktree);
  } finally {
    paintTabNode = paint;
    syncWatchedFiles = watch;
    seatStoredTerms = seat;
  }
  const own = tabs.filter((tab) => tab.worktree === worktree);
  seen.tabs = own.length;
  seen.drawn = own.filter((tab) => document.querySelector(`[data-tab="${CSS.escape(tab.id)}"]`)).length;
  seen.labels = own.map(tabLabel).filter((label, at) => label === `stored ${at + 1}`).length;
  return seen;
}

/* One past conversation picked while its workspace is still waking the rest
 * (t-193322). The door used to wait for every stored conversation of the
 * workspace — the eager loop behind the front — so one slow wake held every
 * pick. It waits now only for the tab whose record holds the one asked for:
 * a tab waiting its turn is woken at once, a tab already waking is joined,
 * and a conversation no tab holds is asked for straight away. The backend
 * stub judges "already standing" when it is asked, so a second process for
 * one conversation shows as a second spawn. */
async function exercisePickedConversation() {
  const worktree = "/tmp/zo-restore/picked";
  const id = (n) => `session-179000000030${n}-0`;
  const known = (n) => ({ agent: "zo", session: { key: "session_id", id: id(n) } });
  const standing = new Map();
  const spawned = [];
  let nextTerm = 9900;
  let releaseA;
  const holdA = new Promise((done) => { releaseA = done; });
  window.__ANSWER__.save_pane_layouts = () => null;
  window.__ANSWER__.open_term_tab = () => (nextTerm += 1);
  window.__ANSWER__.resume_session = async (args) => {
    const asked = args.session.id;
    if (standing.has(asked)) return { term: standing.get(asked), standing: true };
    spawned.push(asked);
    const term = (nextTerm += 1);
    if (asked === id(1)) await holdA;
    standing.set(asked, term);
    return { term, standing: false };
  };
  const record = (n, focused = false) => ({
    id: n, root: { type: "leaf" }, focused,
    ...(n > 0 && { agents: { 0: { agent: "zo", key: "session_id", id: id(n) } }, running: { 0: "zo" } }),
  });
  const settle = (ms) => new Promise((done) => setTimeout(done, ms));
  const within = (promise, ms) => Promise.race([promise.then(() => "settled"), settle(ms).then(() => "waiting")]);
  activeWorktreePath = worktree;
  // The eye on a plain shell; conversations A (1) and B (2) wait their turns
  // behind it, A first — and A's wake does not come back until released.
  await restoreWorktreeLayouts(worktree, [record(0, true), record(1), record(2)]);
  await settle(50);
  const seen = { aWaking: spawned.includes(id(1)) && !standing.has(id(1)) };
  let doorA = null;
  try {
    seen.unheld = await within(reopenConversationIn(worktree, known(3)), 1500);
    seen.behind = await within(reopenConversationIn(worktree, known(2)), 1500);
    const b = tabs.find((tab) => tab.worktree === worktree && tab.storedId === 2);
    seen.bAwake = Boolean(b && !b.asleep && paneLeaves(b.layout).includes(standing.get(id(2))));
    doorA = reopenConversationIn(worktree, known(1));
    seen.aBeforeItsWake = await within(doorA, 300);
  } finally {
    releaseA();
  }
  seen.aAfterItsWake = doorA ? await within(doorA, 1500) : "never asked";
  await within(storedWakesSettled(worktree), 1500);
  seen.spawned = [1, 2, 3].map((n) => spawned.filter((one) => one === id(n)).length);
  return seen;
}

async function testRestorePriorities(browser, origin, ok) {
  {
    const { page, faults } = await openWindowTestPage(browser, origin);
    try {
      const seen = await page.evaluate(exerciseRestoreBatch);
      console.log(`MEASURE tab nodes painted by the open loop of a ${seen.count}-tab restore: ${seen.loop?.paints} (watch list asked ${seen.loop?.watches}×)`);
      ok(
        "a restore of sixty stored tabs paints each tab node once and asks for the watch list once, not once per tab opened",
        seen.loop?.paints === seen.count && seen.loop.watches === 1,
        JSON.stringify(seen),
      );
      ok(
        "and all sixty tabs stand on the strip, drawn, with their stored names",
        seen.tabs === seen.count && seen.drawn === seen.count && seen.labels === seen.count && faults.length === 0,
        JSON.stringify({ seen, faults }),
      );
    } finally {
      await page.close();
    }
  }
  const { page, faults } = await openWindowTestPage(browser, origin);
  try {
    const seen = await page.evaluate(exercisePickedConversation);
    ok(
      "a picked conversation no tab holds opens while another conversation of its workspace is still waking",
      seen.aWaking && seen.unheld === "settled" && seen.spawned[2] === 1,
      JSON.stringify(seen),
    );
    ok(
      "a picked conversation waiting its turn behind a slow wake is woken at once, in its own tab, and started once",
      seen.behind === "settled" && seen.bAwake && seen.spawned[1] === 1,
      JSON.stringify(seen),
    );
    ok(
      "picking the conversation that is waking waits for that wake and starts no second process",
      seen.aBeforeItsWake === "waiting" && seen.aAfterItsWake === "settled" && seen.spawned[0] === 1 && faults.length === 0,
      JSON.stringify({ seen, faults }),
    );
  } finally {
    await page.close();
  }
}

export async function testZoRestore(browser, origin, ok) {
  await testRestorePriorities(browser, origin, ok);
  await testLateViewers(browser, origin, ok);
  await testComparisonRoundTrip(browser, origin, ok);
  await testRestoredComparisons(browser, origin, ok);
  await testInterruptedVisit(browser, origin, ok);
  const { page, faults } = await openWindowTestPage(browser, origin);
  try {
    const seen = await page.evaluate(exerciseZoRestore);
    console.log(`MEASURE zo panes back after a restart with another workspace in front: ${seen.restoredZo}/3`);
    ok(
      "every stored zo pane wakes in its own workspace's folder, whichever workspace is in front — two workspaces, three panes, all three back",
      seen.restoredZo === 3 && seen.eachInItsOwn && seen.refusedShells === 0,
      JSON.stringify(seen),
    );
    ok(
      "a conversation that cannot come back says so in the pane that stands in for it — zo's own line and the command that goes on — and the shell carries it",
      seen.refusedPaneSays && seen.carried,
      JSON.stringify(seen),
    );
    ok(
      "a new conversation typed into that shell does not erase the one it replaced: kept as owed in the file, and named in one line with how to go on",
      seen.toldOwed && seen.newHeld && seen.owedKept,
      JSON.stringify(seen),
    );
    ok(
      "two doors on one conversation while its workspace is still opening both wake it in that workspace, and one process opens it",
      seen.twoDoorsOneProcess,
      JSON.stringify(seen),
    );
    ok(
      "Claude and Codex panes come back on the same road with the same agent, session and grid",
      seen.vendorsBack,
      JSON.stringify(seen),
    );
    const tab = await page.evaluate(exerciseSplitRestore);
    const pick = page.locator(`[data-tab="${tab}"]`);
    await pick.click();
    await pick.click();
    const split = await page.evaluate(() => window.__FINISH_SPLIT__());
    const { partial, record } = split;
    const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
    ok(
      "a pane that exits early and a refused shell leave later panes usable with their own titles, names and focus",
      same(partial.live, [9701, 9703]) && partial.calls === 4 && partial.active === 9703 && partial.expanded === 9703 &&
        same(partial.titles, { 9701: "one", 9703: "three" }) && same(partial.names, { 9703: "last" }),
      JSON.stringify(partial),
    );
    ok(
      "another save keeps the full split, conversations and original screen ordinals but only living terminal IDs",
      same(partial.saved?.root, record.root) && same(partial.saved.agents, record.agents) && same(partial.saved.owed, record.owed) &&
        same(partial.saved.terms, { 1: 9701, 3: 9703 }) && partial.saved.active === 3 && partial.saved.expanded === 3 && partial.saved.pinned,
      JSON.stringify(partial.saved),
    );
    ok(
      "picking the tab again retries only missing leaves once, preserves a newer selection and restores each coordinator once",
      same(split.calls, split.expected) && same(split.live, [9800, 9701, 9802, 9703]) && same(split.leaders, [9701, 9703, 9800, 9802]) &&
        split.active === 9701 && split.saved?.active === 1 && split.saved.root.ratio === 0.58 && split.saved.expanded == null &&
        same(split.saved.titles, { ...record.titles, 1: "renamed" }) && same(split.saved.owed, record.owed),
      JSON.stringify(split),
    );
    const editedTab = await page.evaluate(exerciseEditedSplit);
    await page.locator(`[data-tab="${editedTab}"]`).click();
    const edit = await page.evaluate(() => window.__EDIT_SPLIT__());
    ok(
      "a temporary focus does not replace the missing selection and a later split edit wins over a pending retry",
      edit.before?.active === 0 && edit.before.expanded === 0 && same(edit.before.terms, { 1: 9911 }) &&
        edit.retries === 1 && same(edit.closed, [9912]) && same(edit.live, [9911, 9913]) && edit.saved.active === 1 &&
        edit.saved.root.direction === "horizontal" && edit.saved.owed?.[0]?.id === edit.missing,
      JSON.stringify(edit),
    );
    ok("restoring zo panes raised no renderer errors", faults.length === 0, faults.join("\n"));
  } finally {
    await page.close();
  }
}
