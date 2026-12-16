import { openWindowTestPage } from "./window-boot.mjs";

// A pane follows its agent into the worktree its process moved to. The
// backend's `term:cwd` is stubbed; the catalog carries a project with a child
// checkout under `.zo/worktrees/` and a second project whose path is a prefix
// of a stranger's.
export async function exercisePaneFollow() {
  const settle = (ms = 80) => new Promise((done) => setTimeout(done, ms));
  const catalog = window.__ANSWER__.project_catalog;
  const priorLocale = locale;
  locale = "en";
  window.__ANSWER__.project_catalog = () => [
    {
      name: "follow", path: "/tmp/follow",
      worktrees: [
        { path: "/tmp/follow", branch: "main", is_main: true, active: true, is_folder: false },
        { path: "/tmp/follow/.zo/worktrees/feat", branch: "feat", is_main: false, active: false, is_folder: false },
        { path: "/tmp/follow/.zo/worktrees/detached", branch: null, is_main: false, active: false, is_folder: false },
      ],
    },
    { name: "follow-b", path: "/tmp/follow-b", worktrees: [{ path: "/tmp/follow-b", branch: "main", is_main: true, active: false, is_folder: false }] },
  ];
  await refreshWorktrees(); await settle();
  paintWorktreeAgents();
  // 「에이전트 창 없음」 is said once, on the project's head with the count of its checkouts that hold no agent window
  // (t-84799 A1) — not again on every row.
  const head = () => document.querySelector('.proj-row[data-project-path="/tmp/follow"] .proj-unseated');
  const emptyExplained = head()?.hidden === false && head()?.textContent === "No agent window 3";
  const rowsSayNothing = document.querySelectorAll(".wt-row .wt-unseated").length === 0;
  locale = "ko"; applyLocale();
  paintWorktreeAgents();
  const captionLocalized = head()?.textContent === "에이전트 창 없음 3";
  mountTermTab(9401, { agent: "zo", worktree: "/tmp/follow" }, { placement: "tab", focus: false });
  paneAgents.set(9401, "zo");
  const fire = (cwd) => { for (const handler of window.__LISTENERS__["term:cwd"] ?? []) handler({ payload: { term: 9401, cwd } }); };
  const seen = { before: tabOfTerm(9401)?.worktree };
  fire("/tmp/follow/.zo/worktrees/feat/crates/zerocode-shell"); await settle(); await settle();
  seen.followed = tabOfTerm(9401)?.worktree;
  // The agent stands in main, then follows into feat: of the three checkouts, the ones without a window are main and
  // detached — the head counts again.
  seen.emptyCaptionGone = head()?.textContent === "에이전트 창 없음 2";
  seen.emptyExplained = emptyExplained;
  seen.detachedExplained = rowsSayNothing;
  seen.captionLocalized = captionLocalized;
  fire("/tmp/follow-bee/src"); await settle(); await settle();
  seen.prefixSafe = tabOfTerm(9401)?.worktree;
  fire("/tmp/follow/ui"); await settle(); await settle();
  seen.backToRoot = tabOfTerm(9401)?.worktree;
  seen.agentKept = paneAgents.get(9401) === "zo" && !!tabOfTerm(9401);
  // A plain shell is not an agent: a person cd-ing into another checkout must
  // not have the tab jump groups under them.
  mountTermTab(9402, { worktree: "/tmp/follow" }, { placement: "tab", focus: false });
  for (const handler of window.__LISTENERS__["term:cwd"] ?? []) handler({ payload: { term: 9402, cwd: "/tmp/follow/.zo/worktrees/feat" } });
  await settle(); await settle();
  seen.plainShellStays = tabOfTerm(9402)?.worktree === "/tmp/follow";
  window.__ANSWER__.project_catalog = catalog;
  locale = priorLocale; applyLocale();
  await refreshWorktrees(); await settle();
  return seen;
}

// The checkout an agent has only just cut inside the repository — Claude Code's
// `.claude/worktrees/<name>`, zo's `.zo/worktrees/<name>` — is one the window's
// list does not hold yet, while the repository's own root contains its path.
// The backend names the checkout the folder is in (`root`); a list that names
// another is read again instead of believed. And the pane in front of the
// person takes the window with it, there and back, when going takes nothing
// from them: the stage draws only the workspace in front, so a pane that
// follows alone leaves the person looking at another tab, their own pane a
// card away.
export async function exerciseFollowIntoAFreshCheckout() {
  const settle = (ms = 80) => new Promise((done) => setTimeout(done, ms));
  const tell = (term, cwd, root) => {
    const payload = { term, cwd, ...(root ? { root } : {}) };
    for (const handler of window.__LISTENERS__["term:cwd"] ?? []) handler({ payload });
  };
  const A = activeWorktreePath;
  const fresh = `${A}/.claude/worktrees/probe`;
  // A second checkout cut later, listed only from the moment the test says.
  const later = `${A}/.claude/worktrees/later`;
  let laterListed = false;
  const nested = `${A}/vendor/lib`;
  const catalog = window.__ANSWER__.project_catalog;
  const activating = window.__ANSWER__.set_active_worktree;
  // The backend's own rule: the checkout `set_active_worktree` chose is the
  // one the list marks active, and the window re-reads where it stands from
  // that mark.
  let standing = A;
  window.__ANSWER__.set_active_worktree = ({ path }) => { standing = path; return "main"; };
  const rows = (withFresh) => [{
    name: "zerocode", path: A,
    worktrees: [
      { path: A, branch: "main", is_main: true, active: standing === A, is_folder: false },
      ...(withFresh ? [{
        path: fresh, branch: "worktree-probe", is_main: false, active: standing === fresh, is_folder: false,
        ownership: "agent-scratch", external_hidden: true,
      }] : []),
      ...(laterListed ? [{
        path: later, branch: "worktree-later", is_main: false, active: standing === later, is_folder: false,
        ownership: "agent-scratch", external_hidden: true,
      }] : []),
    ],
  }];
  // The pane file as the backend keeps it: a save replaces a workspace's set
  // and names its tabs, and a read answers with what was saved. A pane
  // re-seated into a workspace nobody has stepped into is therefore IN that
  // workspace's stored set when the window first goes there.
  const paneFile = {};
  const saving = window.__ANSWER__.save_pane_layouts;
  const readingPanes = window.__ANSWER__.pane_layouts;
  window.__ANSWER__.save_pane_layouts = ({ worktree, layouts }) => {
    const held = paneFile[worktree] ?? [];
    let next = Math.max(0, ...Object.values(paneFile).flat().map((tab) => tab.id ?? 0), ...held.map((tab) => tab.id ?? 0), ...layouts.map((tab) => tab.id ?? 0)) + 1;
    const kept = layouts.map((tab) => ({ ...JSON.parse(JSON.stringify(tab)), id: tab.id ?? next++ }));
    if (kept.length === 0) delete paneFile[worktree];
    else paneFile[worktree] = kept;
    return kept.map((tab) => tab.id);
  };
  window.__ANSWER__.pane_layouts = ({ worktree }) => JSON.parse(JSON.stringify(paneFile[worktree] ?? []));
  let reads = 0;
  window.__ANSWER__.project_catalog = () => rows(false);
  setEveryProjectClosed(false);
  await refreshWorktrees(); await settle();
  // From here the repository has the checkout; the window's list does not
  // until it reads again.
  window.__ANSWER__.project_catalog = () => { reads += 1; return rows(true); };
  const listed = () => shownWorktrees(projects.find((one) => one.path === A)).some((row) => row.path === fresh);
  const seen = {};

  // A pane nobody is at: it follows, and the window stays where it is.
  mountTermTab(9411, { agent: "claude", worktree: A }, { placement: "tab", focus: false });
  paneAgents.set(9411, "claude");
  const frontBefore = activeTabId;
  tell(9411, `${fresh}/crates`, fresh); await settle(); await settle(); await settle();
  seen.fresh = {
    followed: tabOfTerm(9411)?.worktree ?? null,
    read: reads > 0,
    windowStayed: activeWorktreePath === A && activeTabId === frontBefore,
    listed: listed(),
  };
  // 「에이전트 스크래치 숨기기」 hides scratch nobody is in — not the checkout a
  // pane of this window is working in, whose card is the way back to it.
  const hideBefore = hideAgentScratchWorkspaces;
  hideAgentScratchWorkspaces = true;
  seen.hide = { whileAgentThere: listed() };
  tell(9411, A, A); await settle(); await settle();
  seen.hide.backHome = tabOfTerm(9411)?.worktree === A;
  seen.hide.afterAgentLeft = listed();
  hideAgentScratchWorkspaces = hideBefore;

  // A checkout the list will never hold — a repository nested in the project
  // — is asked about once an event and never followed into; a folder the
  // backend names no checkout for is not asked about at all.
  const before = reads;
  tell(9411, `${nested}/src`, nested); await settle(); await settle();
  const once = reads - before;
  tell(9411, `${A}/ui`); await settle(); await settle();
  seen.nested = { stays: tabOfTerm(9411)?.worktree === A, once, unnamedAsksNothing: reads - before === once };

  // The newest report about a pane is the one that places it: a report that
  // waits on a read of the list is dropped by the next one, which says the
  // process stands at home after all.
  // The first report names a checkout the list does not hold yet, so it
  // waits on a read — and that read WILL list the checkout: were the report
  // still waiting when the read answered, the pane would be moved there.
  tell(9411, `${later}/src`, later);
  laterListed = true;
  tell(9411, A, A);
  await settle(); await settle(); await settle();
  seen.newest = {
    listed: projects.some((one) => one.worktrees.some((row) => row.path === later)),
    home: tabOfTerm(9411)?.worktree === A,
    windowStayed: activeWorktreePath === A,
  };

  // The pane in front of the person: the window goes with it, and comes back
  // with it when the agent leaves the checkout. "In front" is what the
  // keyboard itself reads (`frontKeyboardTarget`): the tab the stage shows in
  // the focused leaf, and the pane the keyboard is in.
  mountTermTab(9412, { agent: "claude", worktree: A }, { placement: "tab", focus: true });
  paneAgents.set(9412, "claude");
  setActiveTab(tabOfTerm(9412).id);
  // What the trips must not add: a shell nobody asked for. A list read beside
  // the switch once answered with the checkout being left, and the stage
  // restored for THAT one gave it a first terminal.
  const shells = () => tabs.filter((one) => one.kind === "term").flatMap((one) => paneLeaves(one.layout)).length;
  const shellsBefore = shells();
  tell(9412, `${fresh}/src`, fresh); await settle(); await settle(); await settle(); await settle();
  const moved = tabOfTerm(9412);
  // The checkout is one the window has not stepped into, and its stored set
  // holds the pane that was just re-seated there. Putting that set back must
  // not stand a second tab for the one conversation.
  const there = tabs.filter((one) => one.kind === "term" && one.worktree === fresh);
  seen.went = {
    worktree: moved?.worktree ?? null,
    window: activeWorktreePath,
    keyboard: frontKeyboardTarget()?.term === 9412,
    onStage: activeTabIn(focusedPane)?.id === moved?.id && currentTab()?.id === moved?.id,
    stored: (paneFile[fresh] ?? []).length,
    oneTabThere: there.length === 1 && there[0].id === moved?.id,
    noneAsleep: !tabs.some((one) => one.asleep),
    noShellAdded: shells() === shellsBefore,
  };
  tell(9412, `${A}/ui`, A); await settle(); await settle(); await settle(); await settle();
  const home = tabOfTerm(9412);
  seen.cameBack = {
    worktree: home?.worktree ?? null,
    window: activeWorktreePath,
    keyboard: frontKeyboardTarget()?.term === 9412,
    onStage: activeTabIn(focusedPane)?.id === home?.id && currentTab()?.id === home?.id,
    noShellAdded: shells() === shellsBefore,
    oneTabHome: tabs.filter((one) => one.kind === "term" && paneLeaves(one.layout ?? null).includes(9412)).length === 1,
  };
  // A move of the person's own made while the window is on its way is the
  // later move, and it stays: the pane goes, the window does not follow it.
  mountTermTab(9414, { agent: "claude", worktree: A }, { placement: "tab", focus: true });
  paneAgents.set(9414, "claude");
  setActiveTab(tabOfTerm(9414).id);
  const handInFront = frontKeyboardTarget()?.term === 9414;
  tell(9414, `${fresh}/src`, fresh);
  // The press comes after the report, by the clock the window compares them
  // with — the two are one turn apart here, and the clock ticks coarsely.
  const reported = performance.now();
  while (performance.now() <= reported) { /* the next tick */ }
  noteHandMoved("pointerdown");
  await settle(); await settle(); await settle(); await settle();
  seen.handMoved = {
    inFront: handInFront,
    paneWent: tabOfTerm(9414)?.worktree === fresh,
    windowStayed: activeWorktreePath === A,
  };
  tell(9414, A, A); await settle(); await settle();
  closePaneLeaf(tabOfTerm(9414), 9414); await settle();

  // With a document on the stage the window does not go — going lets go of
  // every document, and nobody pressed anything. The pane leaves alone, as it
  // always has, the document stands, and the keyboard does not go with a pane
  // that is no longer in view.
  // Answered for as long as the document stands: a tab brought forward is
  // read again to see whether its file moved.
  const reading = window.__ANSWER__.read_text_file;
  window.__ANSWER__.read_text_file = () => ({ text: "read me", version: 1 });
  await openPath(`${A}/README.md`); await settle(); await settle();
  const paper = tabs.find(isDocument) ?? null;
  setActiveTab(tabOfTerm(9412).id);
  // The pane is in front before it goes — without that, "the window stayed"
  // would say nothing about the rule that holds it.
  const atKeyboard = frontKeyboardTarget()?.term === 9412;
  tell(9412, `${fresh}/src`, fresh); await settle(); await settle(); await settle();
  const away = tabOfTerm(9412);
  seen.withDocument = {
    opened: paper !== null,
    atKeyboard,
    paneWent: away?.worktree === fresh,
    windowStayed: activeWorktreePath === A,
    documentStands: paper !== null && tabs.includes(paper),
    keyboardNotWithIt: frontKeyboardTarget()?.term !== 9412 && activeTabIn(focusedPane)?.worktree === A,
  };
  // And a page covering the stage is not closed for it either.
  tell(9412, A, A); await settle(); await settle();
  if (paper) dropTab(paper.id);
  setActiveTab(tabOfTerm(9412).id);
  setSettingsOpen(true); await settle();
  // Under the page the keyboard reads no pane at all; the pane is still the
  // one the stage holds in the focused leaf.
  const underPage = activeTabIn(focusedPane)?.id === tabOfTerm(9412)?.id && activePaneOf(tabOfTerm(9412)) === 9412;
  tell(9412, `${fresh}/src`, fresh); await settle(); await settle(); await settle();
  seen.underSettings = {
    atKeyboard: underPage,
    paneWent: tabOfTerm(9412)?.worktree === fresh,
    windowStayed: activeWorktreePath === A,
    pageStands: !settingsView.hidden,
  };
  setSettingsOpen(false);
  // A split gives up the one pane and keeps the rest. With the window held
  // where it is (a document again), the tab that stayed is still the tab in
  // front, the keyboard on the pane beside the one that left.
  tell(9412, A, A); await settle(); await settle();
  await openPath(`${A}/README.md`); await settle(); await settle();
  const pair = tabOfTerm(9412);
  tileTermPane(pair, 9413, { agent: "claude" }, "right", false, 9412);
  paneAgents.set(9413, "claude");
  setActiveTab(pair.id);
  setActivePane(pair, 9412);
  const pairAtKeyboard = frontKeyboardTarget()?.term === 9412;
  tell(9412, `${fresh}/src`, fresh); await settle(); await settle(); await settle();
  seen.split = {
    atKeyboard: pairAtKeyboard,
    leafWent: tabOfTerm(9412)?.worktree === fresh && tabOfTerm(9412)?.id !== pair.id,
    restStayed: tabOfTerm(9413)?.id === pair.id && pair.worktree === A,
    windowStayed: activeWorktreePath === A,
    keyboardKept: activeTabIn(focusedPane)?.id === pair.id && frontKeyboardTarget()?.term === 9413,
  };
  const paperAgain = tabs.find(isDocument) ?? null;
  if (paperAgain) dropTab(paperAgain.id);
  if (reading) window.__ANSWER__.read_text_file = reading;
  else delete window.__ANSWER__.read_text_file;
  seen.paths = { A, fresh };
  window.__ANSWER__.project_catalog = catalog;
  if (activating) window.__ANSWER__.set_active_worktree = activating;
  else delete window.__ANSWER__.set_active_worktree;
  if (saving) window.__ANSWER__.save_pane_layouts = saving;
  else delete window.__ANSWER__.save_pane_layouts;
  if (readingPanes) window.__ANSWER__.pane_layouts = readingPanes;
  else delete window.__ANSWER__.pane_layouts;
  await refreshWorktrees(); await settle();
  return seen;
}

// The row's click is not awaitable. Keep its actual promise so the last
// observation includes every follow hop, not just the first paint of C.
async function testLatestPanePick(browser, origin, ok) {
  for (const [hold, pick, sequence, expected, directory, pin = ""] of [
    ["files", "workspace C", "bc", 9430, "c"],
    ["files", "refused C", "bc", 9420, "b"],
    ["files", "refused C", "bc", 9420, "b", "sub"],
    ["back files", "workspace C", "bac", 9430, "c"],
    ["back write", "workspace C", "bac", 9430, "c"],
    ["crossed reads", "workspace C", "bc", 9430, "c"],
    ["status", "workspace C", "bc", 9430, "c"],
    ["status failure", "workspace C", "bc", 9430, "c"],
    ["apply", "workspace C", "bc", 9430, "c"],
    ["apply", "workspace D", "bd", 9431, "d"],
    ["apply", "previous tab", "ba", 9410, "a"],
    ["apply", "same workspace", "b", 9422, "b"],
    ["failure", "same workspace", "b", 9410, "a"],
    ["failure", "text field", "b", 9410, "a"],
    ["both fail", "workspace C", "bc", 9410, "a"],
    ["newest failure", "workspace C", "bc", 9420, "b"],
    ["success", "workspace C", "bc", 9430, "c"],
    ["failure", "workspace C", "bc", 9430, "c"],
    ["layouts", "workspace C", "bc", 9430, "c"],
    ["layouts", "tab", "b", 9422, "b"],
    ["files", "same workspace", "b", 9422, "b"],
    ["files", "tab", "b", 9422, "b"],
    ["files", "leaf", "b", 9421, "b"],
  ]) {
    const { page, faults } = await openWindowTestPage(browser, origin);
    try {
      const refused = pick === "refused C";
      const back = hold.startsWith("back ");
      await page.evaluate(async ({ hold, refused, pin, back }) => {
        const A = activeWorktreePath;
        const B = `${A}/wt-b`;
        if (pin) heldTreeRoots()[B] = pin;
        const C = `${A}/wt-c`;
        const D = `${A}/wt-d`;
        const test = window.__PICK__ = { backend: A, calls: [], keys: [], clicks: [], reads: 0 };
        const name = (path) => path === A ? "a" : path.slice(-1);
        test.history = () => ({
          visits: navHistory.map(name).join(""), at: navHistoryAt, current: navHistory[navHistoryAt],
          path: activeWorktreePath, shown: currentTab()?.worktree, backend: test.backend, calls: test.calls.join(""),
          back: !el("nav-back").disabled, forward: !el("nav-forward").disabled,
        });
        const answer = window.__ANSWER__;
        answer.project_catalog = () => [{ name: "pick", path: A, worktrees: [A, B, C, D].map((path) => ({
          path, branch: name(path), active: test.backend === path, is_main: path === A,
        })) }];
        setEveryProjectClosed(false);
        await refreshWorktrees();
        el("branch").textContent = "a";
        for (const [term, worktree] of [[9410, A], [9420, B], [9422, B], [9430, C], [9431, D]]) {
          mountTermTab(term, { worktree, agent: "zo" }, { placement: "tab", focus: false });
          paneAgents.set(term, "zo");
        }
        tileTermPane(tabOfTerm(9420), 9421, {}, "right", false);
        paintWorktreeAgents();
        setActiveTab(tabOfTerm(9410).id);
        // A clean document selects a fallback tab on the way out.
        if (hold === "success") {
          answer.read_text_file = () => ({ text: "read me", version: 1 });
          await openPath(`${A}/README.md`);
        }
        const focus = window.focusAgentPane;
        window.focusAgentPane = (...args) => {
          const clicked = focus(...args);
          test.clicks.push(clicked);
          return clicked;
        };
        const walk = window.walkNavHistory;
        window.walkNavHistory = (step) => test.walk = walk(step);
        const delay = () => new Promise((resolve) => { test.release = resolve; });
        answer.set_active_worktree = async ({ path }) => {
          test.calls.push(name(path));
          if (path === A && hold === "back write" && !test.release) await delay();
          if (path === B && ["apply", "failure", "both fail", "newest failure"].includes(hold) && !test.release) await delay();
          if (path === B && (hold === "failure" || hold === "both fail")) throw new Error("B unavailable");
          if (path === C && refused) await new Promise((resolve) => { test.refuse = resolve; });
          // A second write cannot be counted on to repair a late mutation.
          if (path === C && (refused || hold === "newest failure" || hold === "both fail" || test.calls.length > (back ? 3 : 2))) {
            throw new Error("C unavailable");
          }
          test.backend = path;
          if (path === B && hold === "success" && !test.release) await delay();
          return name(path);
        };
        answer.list_dir = async ({ path }) => {
          const root = test.backend;
          if (path && refused) test.pinRead = true;
          if (root === A && hold === "back files" && test.calls.length && !test.release) await delay();
          if (root === B && hold === "files" && !test.release) await delay();
          if (hold === "crossed reads" && root === B) await delay();
          test.directory = root;
          return [{ name: `${path || name(root)}.md`, is_dir: false }];
        };
        answer.pane_layouts = async ({ worktree }) => {
          if (worktree === B) test.reads++;
          if (worktree === B && hold === "layouts" && !test.release) await delay();
          return [];
        };
        answer.scm_status = async () => {
          const root = test.backend;
          if (hold === "crossed reads" && root !== A) {
            await new Promise((resolve) => { test[`status${name(root)}`] = resolve; });
          }
          if (root === B && hold.startsWith("status") && !test.release) {
            await delay();
            if (hold === "status failure") throw new Error("Old status unavailable");
          }
          return { changed: [{ path: `root-${name(root)}.txt`, code: " M" }], ignored: [] };
        };
        answer.term_key = ({ term, press }) => test.keys.push([term, press.key]);
        await reloadFileSurfaces();
      }, { hold, refused, pin, back });
      const checkHistory = async (label, visits, at, calls) => {
        const state = await page.evaluate(() => window.__PICK__.history());
        ok(label, state.visits === visits && state.at === at && state.calls === calls &&
          state.current === state.path && state.shown === state.path && state.backend === state.path &&
          state.back === (at > 0) && state.forward === (at + 1 < visits.length) && faults.length === 0,
          JSON.stringify({ ...state, faults }));
      };
      const row = (term) => `button.wt-agent[data-term="${term}"]`;
      if (hold === "success") {
        await page.evaluate(() => { currentTab().draft = "keep this draft"; });
        await page.click(row(9420));
        await page.click("#save-cancel");
        const kept = await page.evaluate(async () => {
          const test = window.__PICK__;
          await test.clicks.shift();
          const tab = currentTab();
          const safe = tab.draft === "keep this draft" && !test.calls.length && activeWorktreePath === test.backend;
          tab.draft = tab.text;
          return safe;
        });
        ok("canceling the unsaved document prompt keeps the draft and makes no workspace request", kept);
      }
      await page.click(row(9420));
      if (back) {
        await page.evaluate(() => window.__PICK__.clicks[0]);
        await page.click("#nav-back");
      }
      await page.waitForFunction(() => !!window.__PICK__.release);
      if (back) await checkHistory(`Back moves the cursor only when A appears (${hold})`, "ab", hold === "back files" ? 0 : 1, "ba");
      const writing = !["files", "back files", "layouts", "crossed reads"].includes(hold) && !hold.startsWith("status");
      if (pick === "tab" || pick === "previous tab") await page.click(`.tab[data-tab="term:${expected}"]`);
      else if (pick === "leaf") await page.click('.pane-slot[data-term="9421"]');
      else if (pick === "same workspace" || pick === "text field") {
        await page.click(row(9422));
        if (pick === "text field") await page.evaluate(() => {
          const field = document.createElement("input");
          field.id = "next-field";
          document.body.append(field);
          field.focus();
        });
      } else {
        await page.click(row(9430));
        if (pick === "workspace D") await page.click(row(9431));
      }
      if (hold === "crossed reads") {
        // C's files arrive first, B's files second. C must not consume that
        // second listing when its status beats B's own status to the screen.
        await page.waitForFunction(() => {
          const test = window.__PICK__;
          return test.statusb && test.statusc && test.directory === test.backend;
        });
        await page.evaluate(() => window.__PICK__.release());
        await page.waitForFunction(() => window.__PICK__.directory.endsWith("wt-b"));
        await page.evaluate(() => {
          const test = window.__PICK__;
          test.release = test.statusb;
          test.statusc();
        });
      }
      if (refused) await page.waitForFunction(() => !!window.__PICK__.refuse);
      const before = await page.evaluate(async (writing) => {
        const test = window.__PICK__;
        if (test.refuse) {
          // Finish B's listing and its click while C's write is still pending.
          test.release();
          await test.clicks[0];
        } else if (!writing) await test.clicks[1];
        const target = keyboardTarget()?.term;
        const pending = {
          target, path: activeWorktreePath, writes: test.calls.length, inert: el("activity-files").inert, pinRead: test.pinRead,
          previous: tabOfTerm(9410).worktree, recent: navHistory[navHistoryAt],
          marked: document.querySelector(".wt-row.is-active[data-worktree-path]")?.dataset.worktreePath,
        };
        (test.refuse ?? test.release)();
        return pending;
      }, writing);
      await page.evaluate(async () => {
        await Promise.all(window.__PICK__.clicks);
        await window.__PICK__.walk;
        await window.__PAINTED__();
        await invoke("list_dir", { path: "" });
      });
      if (pick === "text field") {
        const kept = await page.evaluate(() => document.activeElement === el("next-field"));
        ok("a refused workspace switch leaves a later text field in focus", kept);
        await page.click('.pane-slot[data-term="9410"]');
      }
      await page.keyboard.press("ArrowDown");
      const seen = await page.evaluate((term) => {
        const { calls, backend, directory, keys } = window.__PICK__;
        const tab = tabOfTerm(term);
        const slot = paneHosts.get(tab.id)?.querySelector(`.pane-slot.is-active[data-term="${term}"]`);
        return {
          calls: calls.join(""), backend, directory, keys,
          path: activeWorktreePath, branch: el("branch").textContent,
          files: fileTree.querySelector(".tree-name")?.textContent, pin: treePinnedRoot(), inert: el("activity-files").inert,
          status: scmStatusOf, changed: scmEntries.map((entry) => entry.path),
          expectedPath: tab.worktree, target: keyboardTarget()?.term, recent: navHistory[navHistoryAt],
          shown: activeTabId === tab.id && readingTerms().has(term) && slot?.getBoundingClientRect().width > 0,
        };
      }, expected);
      const other = pick === "workspace C";
      const mark = sequence.endsWith("a") ? before.previous : `${before.previous}/wt-${sequence.at(-1)}`;
      const pending = writing ? before.marked === mark && before.inert && before.writes === (back ? 2 : 1) &&
        before.path === (back ? `${before.previous}/wt-b` : before.previous) && before.target === (back ? 9420 : 9410)
        : before.target === expected && (!refused || (before.inert && before.marked === mark && !before.pinRead &&
          before.recent === before.path));
      const name = refused ? `if C fails after B's listing finishes, B keeps its ${pin ? "pinned folder" : "root files"} and next key`
        : hold === "newest failure" ? "if C fails after B commits, the files and next key both use B"
        : `a later ${pick} pick keeps the files and next key after B's delayed ${hold}`;
      ok(name,
        pending && !seen.inert && seen.pin === pin && seen.files === `${pin || directory}.md` &&
        seen.status === seen.path && seen.changed.join() === `root-${directory}.txt` &&
        seen.shown && seen.target === expected && seen.keys.length === 1 &&
        seen.keys[0][0] === expected && seen.keys[0][1] === "ArrowDown" && seen.path === seen.expectedPath &&
        seen.backend === seen.path && seen.directory === seen.path && seen.calls === sequence &&
        seen.branch === directory && seen.recent === seen.path && faults.length === 0,
        JSON.stringify({ before, ...seen, faults }));
      if (back || refused) {
        // Picking C drops B from forward history only if Back actually showed A.
        const visits = refused ? "ab" : writing ? "abc" : "ac";
        const reason = refused ? `C refused after B's ${pin ? "pinned" : "root"} listing` : `C picked during ${hold}`;
        await checkHistory(`${reason}: only displayed workspaces appear in history`, visits, visits.length - 1, sequence);
        if (await page.isEnabled("#nav-back")) {
          await page.click("#nav-back");
          await page.evaluate(() => window.__PICK__.walk);
          const calls = sequence + visits.at(-2);
          await checkHistory(`${reason}: one Back click returns to the previous workspace`, visits, visits.length - 2, calls);
          if (refused && await page.isEnabled("#nav-forward")) {
            await page.click("#nav-forward");
            await page.evaluate(() => window.__PICK__.walk);
            await checkHistory(`${reason}: one Forward click returns to B without a duplicate`, visits, 1, `${calls}b`);
          }
        }
      } else if (writing) {
        const visits = directory === "a" ? "a" : `a${directory}`;
        await checkHistory(`${pick} after B's ${hold} skips undisplayed writes`, visits, visits.length - 1, sequence);
      }
      if (hold === "layouts" && other) {
        await page.click(row(9420));
        const retried = await page.evaluate(async () => {
          const test = window.__PICK__;
          await test.clicks.at(-1);
          return test.reads === 2 && keyboardTarget()?.term === 9420 && readingTerms().has(9420);
        });
        ok("an interrupted first visit reads the layouts again on a deliberate return", retried);
      }
    } finally { await page.close(); }
  }
}

// A chord while the old pane is still drawn must not pick that pane in
// place of the workspace whose directory the backend is about to change.
async function testPaneCommandDuringSwitch(browser, origin, ok) {
  for (const [key, outcome, root, source, expected] of [
    ["d", "accepted", "b", 9420, 9440],
    ["d", "refused", "a", 9410, 9440],
    ["d", "picked C", "c", 9430, 9430],
    ["d", "another B tab", "b", 9422, 9422],
    ["d", "source exited, refused", "a", 9410, 9411],
    ["]", "accepted", "b", 9420, 9421],
    ["]", "refused", "a", 9410, 9411],
    ["]", "picked C", "c", 9430, 9430],
    ["[", "accepted", "b", 9420, 9422],
  ]) {
    const { page, faults } = await openWindowTestPage(browser, origin);
    try {
      const mod = await page.evaluate(async ({ key, outcome }) => {
        const A = activeWorktreePath, B = `${A}/wt-b`, C = `${A}/wt-c`;
        const name = (path) => path === A ? "a" : path.slice(-1);
        const test = window.__SWITCH__ = { backend: A, opens: [], keys: [], clicks: [] };
        const answer = window.__ANSWER__;
        answer.project_catalog = () => [{ name: "switch", path: A, worktrees: [A, B, C].map((path) => ({
          path, branch: name(path), active: test.backend === path, is_main: path === A,
        })) }];
        answer.list_dir = async () => {
          if (test.backend === B && outcome === "accepted" && !test.files) {
            await new Promise((resolve) => { test.files = resolve; });
          }
          return [{ name: `${name(test.backend)}.md`, is_dir: false }];
        };
        answer.pane_layouts = () => [];
        setEveryProjectClosed(false);
        await refreshWorktrees();
        await reloadFileSurfaces();
        el("branch").textContent = "a";
        for (const [term, worktree] of [[9410, A], [9420, B], [9430, C]]) {
          mountTermTab(term, { worktree, agent: "zo" }, { placement: "tab", focus: false });
          paneAgents.set(term, "zo");
          if (key !== "d" || (worktree === B && outcome === "accepted") || (worktree === A && outcome === "source exited, refused")) {
            tileTermPane(tabOfTerm(term), term + 1, {}, "right", false);
            if (key === "[") tileTermPane(tabOfTerm(term), term + 2, {}, "right", false, term + 1);
            else togglePaneExpanded(tabOfTerm(term), term);
          }
        }
        if (outcome === "another B tab") {
          mountTermTab(9422, { worktree: B, agent: "zo" }, { placement: "tab", focus: false });
          paneAgents.set(9422, "zo");
        }
        paintWorktreeAgents();
        setActiveTab(tabOfTerm(9410).id);
        const focus = window.focusAgentPane;
        window.focusAgentPane = (...args) => {
          const click = focus(...args);
          test.clicks.push(click);
          return click;
        };
        answer.set_active_worktree = async ({ path }) => {
          if (path === B) {
            await new Promise((resolve) => { test.release = resolve; });
            if (outcome.endsWith("refused")) throw new Error("B unavailable");
          }
          test.backend = path;
          return name(path);
        };
        answer.open_term_tab = ({ plain }) => {
          test.opens.push({ root: test.backend, plain });
          return 9440;
        };
        answer.term_key = ({ term, press }) => test.keys.push([term, press.key]);
        return usesCommandModifier ? "Meta" : "Control";
      }, { key, outcome });
      await page.click('button.wt-agent[data-term="9420"]');
      await page.waitForFunction(() => !!window.__SWITCH__.release);
      await page.evaluate(() => keySink.focus());
      await page.keyboard.press(`${mod}+${key}`);
      await page.keyboard.press("ArrowUp");
      const before = await page.evaluate(() => {
        const { keys, opens } = window.__SWITCH__;
        return { target: keyboardTarget()?.term, opened: opens.length, keys: keys.splice(0) };
      });
      if (outcome === "picked C") await page.click('button.wt-agent[data-term="9430"]');
      if (outcome === "another B tab") await page.click('button.wt-agent[data-term="9422"]');
      if (outcome === "source exited, refused") await page.evaluate(() => dropClosedTermLeaf(9410, "exit"));
      await page.evaluate(() => window.__SWITCH__.release());
      // The terminal command need not wait for the file listing, and the
      // later reply to the row click must not move the keyboard back.
      if (outcome === "accepted") {
        await page.waitForFunction(() => !!window.__SWITCH__.files);
        await page.evaluate(() => window.__PAINTED__());
        before.filesPending = await page.evaluate(() => keyboardTarget()?.term);
        await page.evaluate(() => window.__SWITCH__.files());
      }
      await page.evaluate(async () => {
        await Promise.all(window.__SWITCH__.clicks);
        await window.__PAINTED__();
      });
      await page.keyboard.press("ArrowDown");
      const seen = await page.evaluate(() => {
        const { backend, opens, keys } = window.__SWITCH__;
        const tab = currentTab();
        const target = keyboardTarget()?.term;
        const slot = paneHosts.get(tab?.id)?.querySelector(`.pane-slot.is-active[data-term="${target}"]`);
        return {
          backend, opens, keys, target, tab: tab?.id, worktree: tab?.worktree, root: activeWorktreePath,
          sidebar: document.querySelector(".wt-row.is-active[data-worktree-path]")?.dataset.worktreePath,
          branch: el("branch").textContent, files: fileTree.querySelector(".tree-name")?.textContent,
          visible: [...readingTerms()], shown: slot?.getBoundingClientRect().width > 0,
        };
      });
      const split = expected === 9440;
      ok(`${mod}+${key} during B's write (${outcome}) keeps the shell, files and next key in ${root.toUpperCase()}`,
        before.target === 9410 && !before.opened && before.keys.length === 1 && before.keys[0][0] === 9410 &&
        (outcome !== "accepted" || before.filesPending === expected) && seen.backend === seen.root && seen.sidebar === seen.root &&
        seen.branch === root && seen.files === `${root}.md` && seen.worktree === seen.root && seen.tab === `term:${source}` &&
        seen.shown && seen.visible.includes(expected) && seen.target === expected &&
        seen.keys.length === 1 && seen.keys[0][0] === expected && seen.keys[0][1] === "ArrowDown" &&
        (split ? seen.opens.length === 1 && seen.opens[0].root === seen.root && seen.opens[0].plain : !seen.opens.length) && !faults.length,
        JSON.stringify({ before, ...seen, faults }));
    } finally { await page.close(); }
  }
}

// Following a pane into an unvisited worktree must neither overwrite that
// worktree's unread stored tabs nor carry the old worktree's per-worktree id.
export async function exerciseFollowIntoUnrestoredWorktree() {
  const settle = (ms = 80) => new Promise((done) => setTimeout(done, ms));
  const tell = (term, cwd, root) => {
    const payload = { term, cwd, ...(root ? { root } : {}) };
    for (const handler of window.__LISTENERS__["term:cwd"] ?? []) handler({ payload });
  };
  const A = activeWorktreePath;
  const bgTarget = `${A}/wt-unrestored-bg`;
  const overlapTarget = `${A}/wt-unrestored-overlap`;
  const excludedTarget = `${A}/wt-unrestored-excluded`;
  const fgTarget = `${A}/wt-unrestored-fg`;
  const priorAnswers = { ...window.__ANSWER__ };
  let standing = A;
  const paneFile = {};
  const storedRecord = (id, sessionId, focused = false) => ({
    id,
    root: { type: "leaf" },
    agents: { 0: { agent: "zo", key: "session_id", id: sessionId } },
    running: { 0: "zo" },
    focused,
    awake: true,
  });
  paneFile[bgTarget] = [
    storedRecord(1, "session-1001-0"),
    storedRecord(2, "session-1002-0", true),
    storedRecord(3, "session-1003-0"),
  ];

  let nextTerm = 9800;
  const resumed = [];
  const extraShells = [];
  const standingSessions = new Map();
  let overlapDeferArmed = false;
  let overlapBootReadStarted = false;
  let releaseOverlapBootRead = null;
  window.__ANSWER__.set_active_worktree = ({ path }) => {
    standing = path;
    return path === A ? "main" : path.split("/").at(-1);
  };
  window.__ANSWER__.project_catalog = () => [{
    name: "unrestored",
    path: A,
    worktrees: [
      { path: A, branch: "main", is_main: true, active: standing === A, is_folder: false },
      { path: bgTarget, branch: "wt-unrestored-bg", is_main: false, active: standing === bgTarget, is_folder: false },
      { path: overlapTarget, branch: "wt-unrestored-overlap", is_main: false, active: standing === overlapTarget, is_folder: false },
      { path: excludedTarget, branch: "wt-unrestored-excluded", is_main: false, active: standing === excludedTarget, is_folder: false },
      { path: fgTarget, branch: "wt-unrestored-fg", is_main: false, active: standing === fgTarget, is_folder: false },
    ],
  }];
  // Per-worktree IDs (1, 2, 3...) matching `pane_layout.rs:store` and
  // `TabLayout::normalized()`: sleeping records echoed from `tab.asleep`
  // preserve `awake`, while live tabs serialize without `awake`.
  window.__ANSWER__.save_pane_layouts = ({ worktree, layouts }) => {
    const held = paneFile[worktree] ?? [];
    let next = Math.max(
      0,
      ...held.map((tab) => tab.id ?? 0),
      ...layouts.map((tab) => tab.id ?? 0),
    ) + 1;
    const kept = layouts.map((tab) => {
      const copy = JSON.parse(JSON.stringify(tab));
      if (copy.id == null) copy.id = next++;
      return copy;
    });
    if (kept.length === 0) delete paneFile[worktree];
    else paneFile[worktree] = kept;
    return kept.map((tab) => tab.id);
  };
  window.__ANSWER__.pane_layouts = ({ worktree }) => {
    const snapshot = JSON.parse(JSON.stringify(paneFile[worktree] ?? []));
    if (worktree === overlapTarget && overlapDeferArmed) {
      overlapDeferArmed = false;
      overlapBootReadStarted = true;
      return new Promise((resolve) => {
        releaseOverlapBootRead = () => resolve(snapshot);
      });
    }
    return snapshot;
  };
  // Mirrors `standing_pane_worktrees` with the 8 GB low-memory conversation
  // budget excluding `excludedTarget` even though its sleeping tabs are awake.
  window.__ANSWER__.standing_pane_worktrees = () =>
    Object.entries(paneFile)
      .filter(([worktree, layouts]) => worktree !== excludedTarget && layouts.some((tab) => tab.awake))
      .map(([worktree]) => worktree);
  window.__ANSWER__.resume_session = async (args) => {
    await settle(15);
    resumed.push({ agent: args.agent, id: args.session.id, worktree: args.worktree ?? null });
    if (standingSessions.has(args.session.id)) {
      return { term: standingSessions.get(args.session.id), standing: true };
    }
    const term = (nextTerm += 1);
    standingSessions.set(args.session.id, term);
    return { term, standing: false };
  };
  window.__ANSWER__.open_term_tab = (args) => {
    const term = (nextTerm += 1);
    extraShells.push({ term, args });
    return term;
  };
  setEveryProjectClosed(false);
  await refreshWorktrees();
  await settle();

  const seen = { paths: { A, bgTarget, overlapTarget, excludedTarget, fgTarget } };

  // 1. Background follow (`focus: false`) into an unvisited checkout with 3
  //    stored zo sessions and a colliding storedId = 1 on the moving tab.
  mountTermTab(9501, { agent: "zo", worktree: A }, { placement: "tab", focus: false });
  paneAgents.set(9501, "zo");
  paneSessions.set(9501, { agent: "zo", resumable: true, session: { key: "session_id", id: "session-1004-0" } });
  tabOfTerm(9501).storedId = 1;
  tell(9501, `${bgTarget}/src`, bgTarget);
  await paneSaveSettled(bgTarget);
  await settle();
  await settle();
  const bgSaved = paneFile[bgTarget] ?? [];
  seen.background = {
    movedWorktree: tabOfTerm(9501)?.worktree ?? null,
    windowStayed: activeWorktreePath === A,
    savedIds: bgSaved.map((rec) => rec.id),
    savedSessions: bgSaved.map((rec) => rec.agents?.[0]?.id ?? null),
    savedAwakeFlags: bgSaved.map((rec) => Boolean(rec.awake)),
    movedStoredId: tabOfTerm(9501)?.storedId ?? null,
    focusedSavedId: bgSaved.find((rec) => rec.focused)?.id ?? null,
    asleepCount: tabs.filter((tab) => tab.kind === "term" && tab.worktree === bgTarget && tab.asleep).length,
    resumedWhileBehind: resumed.length,
    extraShellsWhileBehind: extraShells.length,
  };

  // Boot restore-behind wakes seeded `awake` tabs because sleeping records
  // retain `awake: true` on disk and `standing_pane_worktrees` lists bgTarget.
  await restoreStandingWorkspaces();
  await storedWakesSettled(bgTarget);
  await settle();
  seen.standingAfterBackground = {
    windowStayed: activeWorktreePath === A,
    resumedIds: resumed.map((call) => call.id),
    resumedWorktrees: resumed.map((call) => call.worktree),
    bgTabCount: tabs.filter((tab) => tab.kind === "term" && tab.worktree === bgTarget).length,
    asleepLeft: tabs.filter((tab) => tab.kind === "term" && tab.worktree === bgTarget && tab.asleep).length,
    extraShells: extraShells.length,
  };

  // 2. Overlapping reads: boot `restoreWorktreeLayouts(..., { behind: true })`
  //    starts `pane_layouts` first, a background follow-cwd save seeds
  //    `paneSetsBehind` while boot's read is still in flight, and then boot's
  //    read resolves. All `awake` stored zo sessions must still resume once.
  paneFile[overlapTarget] = [
    storedRecord(1, "session-3001-0"),
    storedRecord(2, "session-3002-0", true),
    storedRecord(3, "session-3003-0"),
  ];
  overlapDeferArmed = true;
  const overlapResumedBefore = resumed.length;
  const overlapExtraShellsBefore = extraShells.length;
  const overlapRestore = restoreWorktreeLayouts(overlapTarget, null, { behind: true });
  await settle(20);
  mountTermTab(9503, { agent: "zo", worktree: A }, { placement: "tab", focus: false });
  paneAgents.set(9503, "zo");
  paneSessions.set(9503, { agent: "zo", resumable: true, session: { key: "session_id", id: "session-3004-0" } });
  tabOfTerm(9503).storedId = 1;
  tell(9503, `${overlapTarget}/src`, overlapTarget);
  await paneSaveSettled(overlapTarget);
  await settle();
  const seededBehindBeforeBootResolved = paneSetsBehind.has(overlapTarget);
  const resumedBeforeBootResolved = resumed.length - overlapResumedBefore;
  releaseOverlapBootRead?.();
  const overlapRestored = await overlapRestore;
  await storedWakesSettled(overlapTarget);
  await settle();
  const overlapResumed = resumed.slice(overlapResumedBefore);
  seen.overlap = {
    bootReadStarted: overlapBootReadStarted,
    seededBehindBeforeBootResolved,
    resumedBeforeBootResolved,
    restored: overlapRestored,
    windowStayed: activeWorktreePath === A,
    savedIds: (paneFile[overlapTarget] ?? []).map((rec) => rec.id),
    resumedIds: overlapResumed.map((call) => call.id),
    resumedWorktrees: overlapResumed.map((call) => call.worktree),
    tabCount: tabs.filter((tab) => tab.kind === "term" && tab.worktree === overlapTarget).length,
    asleepLeft: tabs.filter((tab) => tab.kind === "term" && tab.worktree === overlapTarget && tab.asleep).length,
    extraShells: extraShells.length - overlapExtraShellsBefore,
  };

  // 3. Low-memory budget exclusion: `standing_pane_worktrees` intentionally
  //    excludes `excludedTarget`. A background follow-cwd save seeds its
  //    sleeping tabs and preserves `awake: true` on disk, and
  //    `restoreStandingWorkspaces` must respect the exclusion and leave them
  //    asleep.
  paneFile[excludedTarget] = [
    storedRecord(1, "session-4001-0"),
    storedRecord(2, "session-4002-0", true),
    storedRecord(3, "session-4003-0"),
  ];
  const excludedResumedBefore = resumed.length;
  const excludedExtraShellsBefore = extraShells.length;
  mountTermTab(9504, { agent: "zo", worktree: A }, { placement: "tab", focus: false });
  paneAgents.set(9504, "zo");
  paneSessions.set(9504, { agent: "zo", resumable: true, session: { key: "session_id", id: "session-4004-0" } });
  tabOfTerm(9504).storedId = 1;
  tell(9504, `${excludedTarget}/src`, excludedTarget);
  await paneSaveSettled(excludedTarget);
  await settle();
  await restoreStandingWorkspaces();
  await storedWakesSettled(excludedTarget);
  await settle();
  const excludedSaved = paneFile[excludedTarget] ?? [];
  seen.excluded = {
    windowStayed: activeWorktreePath === A,
    seededBehind: paneSetsBehind.has(excludedTarget),
    savedIds: excludedSaved.map((rec) => rec.id),
    savedSessions: excludedSaved.map((rec) => rec.agents?.[0]?.id ?? null),
    savedAwakeFlags: excludedSaved.map((rec) => Boolean(rec.awake)),
    movedStoredId: tabOfTerm(9504)?.storedId ?? null,
    tabCount: tabs.filter((tab) => tab.kind === "term" && tab.worktree === excludedTarget).length,
    asleepCount: tabs.filter((tab) => tab.kind === "term" && tab.worktree === excludedTarget && tab.asleep).length,
    resumedForExcluded: resumed.filter((call) => call.worktree === excludedTarget).length,
    resumedDuringStanding: resumed.length - excludedResumedBefore,
    extraShells: extraShells.length - excludedExtraShellsBefore,
  };

  // 4. In-front follow (`focus: true`) into an unvisited checkout with 3
  //    stored zo sessions and a colliding storedId = 1 on the moving tab.
  paneFile[fgTarget] = [
    storedRecord(1, "session-2001-0"),
    storedRecord(2, "session-2002-0", true),
    storedRecord(3, "session-2003-0"),
  ];
  mountTermTab(9502, { agent: "zo", worktree: A }, { placement: "tab", focus: true });
  paneAgents.set(9502, "zo");
  paneSessions.set(9502, { agent: "zo", resumable: true, session: { key: "session_id", id: "session-2004-0" } });
  const fgTab = tabOfTerm(9502);
  fgTab.storedId = 1;
  setActiveTab(fgTab.id);
  keySink.focus();
  const resumedBefore = resumed.length;
  const extraShellsBefore = extraShells.length;
  tell(9502, `${fgTarget}/src`, fgTarget);
  await (stageGoingWithAPane ?? Promise.resolve());
  await paneSaveSettled(fgTarget);
  await storedWakesSettled(fgTarget);
  await settle();
  await settle();
  const fgMoved = tabOfTerm(9502);
  const fgSaved = paneFile[fgTarget] ?? [];
  const fgResumed = resumed.slice(resumedBefore);
  seen.inFront = {
    windowMoved: activeWorktreePath === fgTarget,
    movedWorktree: fgMoved?.worktree ?? null,
    movedStoredId: fgMoved?.storedId ?? null,
    savedIds: fgSaved.map((rec) => rec.id),
    fgTabCount: tabs.filter((tab) => tab.kind === "term" && tab.worktree === fgTarget).length,
    movedTabCount: tabs.filter((tab) => tab.kind === "term" && paneLeaves(tab.layout ?? null).includes(9502)).length,
    noneAsleep: !tabs.some((tab) => tab.kind === "term" && tab.worktree === fgTarget && tab.asleep),
    resumedIds: fgResumed.map((call) => call.id),
    resumedWorktrees: fgResumed.map((call) => call.worktree),
    extraShells: extraShells.length - extraShellsBefore,
    keyboardOnMoved: frontKeyboardTarget()?.term === 9502,
    stageOnMoved: activeTabIn(focusedPane)?.id === fgMoved?.id && currentTab()?.id === fgMoved?.id,
  };

  Object.assign(window.__ANSWER__, priorAnswers);
  for (const key of Object.keys(window.__ANSWER__)) if (!(key in priorAnswers)) delete window.__ANSWER__[key];
  return seen;
}

export async function testPaneFollowsCwd(browser, origin, ok) {
  await testPaneCommandDuringSwitch(browser, origin, ok);
  await testLatestPanePick(browser, origin, ok);
  const { page, faults } = await openWindowTestPage(browser, origin);
  try {
    const seen = await page.evaluate(exercisePaneFollow);
    ok(
      "a pane follows its agent into the checkout its process moved to — the deepest containing worktree, never a prefix sibling — and back; a plain shell stays put",
      seen.before === "/tmp/follow" &&
        seen.followed === "/tmp/follow/.zo/worktrees/feat" &&
        seen.prefixSafe === "/tmp/follow/.zo/worktrees/feat" &&
        seen.backToRoot === "/tmp/follow" &&
        seen.agentKept &&
        seen.plainShellStays && seen.emptyExplained && seen.emptyCaptionGone && seen.detachedExplained && seen.captionLocalized,
      JSON.stringify(seen),
    );
    ok("following a pane raised no renderer errors", faults.length === 0, faults.join("\n"));
  } finally { await page.close(); }
  const fresh = await openWindowTestPage(browser, origin);
  try {
    const seen = await fresh.page.evaluate(exerciseFollowIntoAFreshCheckout);
    const { A, fresh: checkout } = seen.paths ?? {};
    ok(
      "a pane follows its agent into a checkout cut a moment ago inside the repository — the list is read again when the backend names a checkout it does not hold",
      seen.fresh?.followed === checkout && seen.fresh.read && seen.fresh.windowStayed && seen.fresh.listed,
      JSON.stringify(seen.fresh),
    );
    ok(
      "hiding agent scratch keeps the card of a checkout a pane of this window is working in, and hides it once the pane has left",
      seen.hide?.whileAgentThere === true && seen.hide.backHome && seen.hide.afterAgentLeft === false,
      JSON.stringify(seen.hide),
    );
    ok(
      "a checkout the list never holds is asked about once an event and not followed into; a folder with no checkout named asks nothing",
      seen.nested?.stays && seen.nested.once === 1 && seen.nested.unnamedAsksNothing,
      JSON.stringify(seen.nested),
    );
    ok(
      "a report that waits on the list is replaced by the next one about the same pane",
      seen.newest?.listed && seen.newest.home && seen.newest.windowStayed,
      JSON.stringify(seen.newest),
    );
    ok(
      "the pane in front of the person takes the window with it into a checkout it has not stepped into — its own stored record not put back as a second tab — and back",
      seen.went?.worktree === checkout && seen.went.window === checkout && seen.went.keyboard && seen.went.onStage &&
        seen.went.stored === 1 && seen.went.oneTabThere && seen.went.noneAsleep && seen.went.noShellAdded &&
        seen.cameBack?.worktree === A && seen.cameBack.window === A && seen.cameBack.keyboard && seen.cameBack.onStage &&
        seen.cameBack.noShellAdded && seen.cameBack.oneTabHome,
      JSON.stringify({ went: seen.went, cameBack: seen.cameBack }),
    );
    ok(
      "a move of the person's own made while the window is on its way stays: the pane goes and the window does not follow",
      seen.handMoved?.inFront && seen.handMoved.paneWent && seen.handMoved.windowStayed,
      JSON.stringify(seen.handMoved),
    );
    ok(
      "with a document on the stage, or a page over it, the window stays: the pane goes alone, nothing is closed, and the keyboard does not go with it",
      seen.withDocument?.opened && seen.withDocument.atKeyboard && seen.withDocument.paneWent &&
        seen.withDocument.windowStayed && seen.withDocument.documentStands && seen.withDocument.keyboardNotWithIt &&
        seen.underSettings?.atKeyboard && seen.underSettings.paneWent && seen.underSettings.windowStayed &&
        seen.underSettings.pageStands,
      JSON.stringify({ withDocument: seen.withDocument, underSettings: seen.underSettings }),
    );
    ok(
      "a split gives up the pane that follows and keeps the rest in front, the keyboard on the pane beside it",
      seen.split?.atKeyboard && seen.split.leafWent && seen.split.restStayed && seen.split.windowStayed &&
        seen.split.keyboardKept,
      JSON.stringify(seen.split),
    );
    ok("following into a fresh checkout raised no renderer errors", fresh.faults.length === 0, fresh.faults.join("\n"));
  } finally { await fresh.page.close(); }
  const unrestored = await openWindowTestPage(browser, origin);
  try {
    const seen = await unrestored.page.evaluate(exerciseFollowIntoUnrestoredWorktree);
    const { bgTarget, overlapTarget, excludedTarget, fgTarget } = seen.paths ?? {};
    ok(
      "background follow into an unvisited checkout preserves its 3 stored zo tabs with distinct per-worktree ids and keeps them asleep",
      seen.background?.movedWorktree === bgTarget &&
        seen.background.windowStayed &&
        JSON.stringify(seen.background.savedIds) === JSON.stringify([1, 2, 3, 4]) &&
        JSON.stringify(seen.background.savedSessions) ===
          JSON.stringify(["session-1001-0", "session-1002-0", "session-1003-0", "session-1004-0"]) &&
        JSON.stringify(seen.background.savedAwakeFlags) === JSON.stringify([true, true, true, false]) &&
        seen.background.movedStoredId === 4 &&
        seen.background.focusedSavedId === 2 &&
        seen.background.asleepCount === 3 &&
        seen.background.resumedWhileBehind === 0 &&
        seen.background.extraShellsWhileBehind === 0,
      JSON.stringify(seen.background),
    );
    ok(
      "restoreStandingWorkspaces wakes seeded awake behind-tabs after a background follow save preserved awake on disk",
      seen.standingAfterBackground?.windowStayed &&
        JSON.stringify([...(seen.standingAfterBackground.resumedIds ?? [])].sort()) ===
          JSON.stringify(["session-1001-0", "session-1002-0", "session-1003-0"]) &&
        seen.standingAfterBackground.resumedWorktrees?.every((path) => path === bgTarget) &&
        seen.standingAfterBackground.bgTabCount === 4 &&
        seen.standingAfterBackground.asleepLeft === 0 &&
        seen.standingAfterBackground.extraShells === 0,
      JSON.stringify(seen.standingAfterBackground),
    );
    ok(
      "overlapping boot restoreWorktreeLayouts and background follow-cwd seed still resumes every awake stored zo session once each with none left asleep",
      seen.overlap?.bootReadStarted &&
        seen.overlap.seededBehindBeforeBootResolved &&
        seen.overlap.resumedBeforeBootResolved === 0 &&
        seen.overlap.restored === true &&
        seen.overlap.windowStayed &&
        JSON.stringify(seen.overlap.savedIds) === JSON.stringify([1, 2, 3, 4]) &&
        seen.overlap.resumedIds?.length === 3 &&
        JSON.stringify([...(seen.overlap.resumedIds ?? [])].sort()) ===
          JSON.stringify(["session-3001-0", "session-3002-0", "session-3003-0"]) &&
        seen.overlap.resumedWorktrees?.every((path) => path === overlapTarget) &&
        seen.overlap.tabCount === 4 &&
        seen.overlap.asleepLeft === 0 &&
        seen.overlap.extraShells === 0,
      JSON.stringify(seen.overlap),
    );
    ok(
      "restoreStandingWorkspaces respects low-memory budget exclusion: follow-seeded awake tabs stay preserved on disk and remain asleep",
      seen.excluded?.windowStayed &&
        seen.excluded.seededBehind &&
        JSON.stringify(seen.excluded.savedIds) === JSON.stringify([1, 2, 3, 4]) &&
        JSON.stringify(seen.excluded.savedSessions) ===
          JSON.stringify(["session-4001-0", "session-4002-0", "session-4003-0", "session-4004-0"]) &&
        JSON.stringify(seen.excluded.savedAwakeFlags) === JSON.stringify([true, true, true, false]) &&
        seen.excluded.movedStoredId === 4 &&
        seen.excluded.tabCount === 4 &&
        seen.excluded.asleepCount === 3 &&
        seen.excluded.resumedForExcluded === 0 &&
        seen.excluded.resumedDuringStanding === 0 &&
        seen.excluded.extraShells === 0,
      JSON.stringify(seen.excluded),
    );
    ok(
      "in-front follow into an unvisited checkout wakes all 3 stored zo sessions once each, keeps the moved pane once with focus, and adds no extra shells",
      seen.inFront?.windowMoved &&
        seen.inFront.movedWorktree === fgTarget &&
        seen.inFront.movedStoredId === 4 &&
        JSON.stringify(seen.inFront.savedIds) === JSON.stringify([1, 2, 3, 4]) &&
        seen.inFront.fgTabCount === 4 &&
        seen.inFront.movedTabCount === 1 &&
        seen.inFront.noneAsleep &&
        JSON.stringify([...(seen.inFront.resumedIds ?? [])].sort()) ===
          JSON.stringify(["session-2001-0", "session-2002-0", "session-2003-0"]) &&
        seen.inFront.resumedWorktrees?.every((path) => path === fgTarget) &&
        seen.inFront.extraShells === 0 &&
        seen.inFront.keyboardOnMoved &&
        seen.inFront.stageOnMoved,
      JSON.stringify(seen.inFront),
    );
    ok("following into an unrestored worktree raised no renderer errors", unrestored.faults.length === 0, unrestored.faults.join("\n"));
  } finally { await unrestored.page.close(); }
}
