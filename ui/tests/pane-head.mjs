import { join } from "node:path";
import { openWindowTestPage } from "./window-boot.mjs";

/* The centre pane, as the passed draft p-6893560125c34552 reads it (IDE design
 * pass 2, B: items 8, 9 and 11).
 *
 *  - A terminal tab whose pane runs an agent wears a head of its own, above its
 *    panes: the agent's name, its model, what it is doing, the line a resumed
 *    conversation names (t-68069's place, `paintPaneHeadPick`) and the
 *    터미널 | 대화 switch — beside the pane it speaks for, not in the title bar.
 *  - The pane reads as its conversation by default: the transcript view, no
 *    hand-over to a wire. The person's pick of the screen is theirs and is not
 *    undone by the next hook event; a question only on the screen still brings
 *    the screen back.
 *  - The answer reads as prose: Geist 16 px on a 24 px line in one 760 px column,
 *    code in a fixed-width chip; the composer floats under that column.
 *
 *   WINDOW_SUITES=pane-head node ui/tests/window.mjs */

const TRANSCRIPT = [
  { role: "user", text: "일정 탭을 B로 바꿔 줘" },
  { role: "assistant", text: "보고서와 사진은 `REPORT.md`에 있습니다. 다음은 게이트입니다." },
];

export async function testPaneHead(browser, origin, ok) {
  const { page } = await openWindowTestPage(browser, origin);
  try {
    await page.setViewportSize({ width: 1700, height: 1000 });
    const seen = await page.evaluate(async (transcript) => {
      const tell = (name, payload) => {
        for (const handler of window.__LISTENERS__[name] ?? []) handler({ payload });
      };
      const settle = () => new Promise((done) => setTimeout(done, 80));
      const reads = new Map();
      window.__ANSWER__.pane_log = (args) => {
        reads.set(args.term, (reads.get(args.term) ?? 0) + 1);
        return { found: true, next: transcript.length, turns: transcript.slice(args.after ?? 0) };
      };
      const wires = [];
      window.__ANSWER__.wire_start = (args) => { wires.push(args); return null; };
      const seen = {};
      const term = await openTermTab({ placement: "tab" });
      await window.__PAINTED__();
      const host = document.querySelector(`.pane-slot[data-term="${term}"]`)?.closest(".panes");
      seen.headBeforeAgent = Boolean(host?.querySelector(":scope > .pane-head:not([hidden])"));
      tell("hook:agent", { term, state: "working", agent: "claude", session: { id: "s-head-0001" }, resumable: true, model: "claude-fable-5-1" });
      await window.__PAINTED__();
      await settle();
      // The head stands first in the tab; its line (the conversation's line and the
      // switch) travels to the conversation's own head while that stands.
      const head = host.querySelector(":scope > .pane-head");
      const line = head.__line;
      seen.headFirst = host.firstElementChild === head;
      seen.toggleInHead = line.contains(el("view-toggle")) && !el("view-toggle").hidden;
      seen.toggleOffTitlebar = !document.querySelector(".titlebar").contains(el("view-toggle"));
      seen.pickSlot = Boolean(line.querySelector(".pane-head-pick"));
      seen.pick = line.querySelector(".pane-head-pick")?.textContent ?? "";
      seen.model = head.querySelector(".pane-head-model")?.textContent ?? "";
      seen.state = head.querySelector(".pane-head-state")?.textContent ?? "";
      // The conversation stands by default — read, not handed to a wire.
      seen.chatByDefault = paneChatOn(term);
      seen.chatPressed = el("view-toggle-chat").getAttribute("aria-pressed");
      seen.wires = wires.length;
      const chat = document.querySelector(`.pane-slot[data-term="${term}"] .pane-chat`);
      seen.chatShown = Boolean(chat) && !chat.hidden;
      // One head line in the conversation (the draft's item 8): the page's own head says who, its
      // model and state, and wears the pane head's conversation line and the switch beside them.
      // A conversation set behind its pane's screen is clipped to nothing (`.is-behind`).
      const shown = (node) => Boolean(node) && !node.closest(".is-behind") && node.getClientRects().length > 0 &&
        node.getBoundingClientRect().height > 0;
      const lines = [...host.querySelectorAll(".pane-head, .chat-head")].filter(shown);
      seen.headLinesInChat = lines.length;
      seen.oneLineHolds = lines.length === 1 && lines[0].contains(el("view-toggle")) &&
        Boolean(lines[0].querySelector(".pane-head-pick")) && lines[0].textContent.includes("claude-fable-5-1");
      // The switch reads 대화 | 터미널, the draft's order.
      seen.switchOrder = [...el("view-toggle").querySelectorAll("button")].map((button) => button.id).join(",");
      // Prose: the terminal's size (2026-11-05, 「우리 화면에 맞게 글짜 크기」) at 1.8, in one
      // column of the page's measure; code is a fixed-width chip.
      await new Promise((done) => setTimeout(done, 300));
      const said = chat?.querySelector(".helper-turn.is-assistant .helper-said");
      const prose = said ? getComputedStyle(said) : null;
      seen.proseSize = prose?.fontSize;
      seen.proseLine = prose?.lineHeight;
      seen.termSize = parseFloat(getComputedStyle(document.documentElement).getPropertyValue("--term-font-size"));
      const column = chat?.querySelector(".helper-turns");
      const turn = chat?.querySelector(".helper-turn.is-assistant");
      seen.turnWidth = Math.round(turn?.getBoundingClientRect().width ?? 0);
      seen.columnWidth = Math.round(column?.getBoundingClientRect().width ?? 0);
      const code = said?.querySelector("code");
      seen.codeFont = code ? getComputedStyle(code).fontFamily : "";
      seen.codeGround = code ? getComputedStyle(code).backgroundColor : "";
      // The column's measure at the page's width (t-81786 P3-16).
      seen.pageWidth = Math.round(chat?.getBoundingClientRect().width ?? 0);
      seen.measure = window.__READING_MEASURE__(chat?.getBoundingClientRect().width ?? 0);
      // The size that width asks for: the terminal's, raised on a wide page (2026-11-06).
      seen.readingSize = window.__READING_SIZE__(chat?.getBoundingClientRect().width ?? 0);
      const dock = chat?.querySelector(".worker-composer");
      const dockBox = dock?.getBoundingClientRect();
      const turnBox = turn?.getBoundingClientRect();
      seen.dockRadius = dock ? getComputedStyle(dock).borderBottomLeftRadius : "";
      seen.dockAligned = dockBox && turnBox ? Math.abs(dockBox.left - turnBox.left) <= 1 && dockBox.width <= seen.measure + 1 : false;
      // A session that asks nothing says so by a triangle and the CLI's word, and no colour:
      // red is the window's word for a failure.
      tell("hook:agent", { term, state: "idle", agent: "claude", session: { id: "s-head-0001" }, resumable: true, permission_mode: "bypassPermissions" });
      await window.__PAINTED__();
      await settle();
      const mode = dock?.querySelector(".worker-composer-mode");
      seen.modeShown = Boolean(mode) && !mode.hidden;
      seen.modeMark = mode?.querySelector("use")?.getAttribute("href") ?? "";
      seen.modeWords = mode?.textContent ?? "";
      const probe = document.createElement("span");
      probe.style.background = "var(--signal-halt)";
      dock.appendChild(probe);
      const halt = getComputedStyle(probe).backgroundColor;
      probe.style.background = "var(--chat-send-bg)";
      const send = getComputedStyle(probe).backgroundColor;
      probe.remove();
      // Read once the send has eased from the stop's colour to its own.
      await new Promise((done) => setTimeout(done, 400));
      const sendButton = dock?.querySelector(".worker-composer-send:not(.is-stop)");
      seen.sendGround = sendButton ? getComputedStyle(sendButton).backgroundColor : "";
      seen.sendNotHalt = seen.sendGround !== halt && seen.sendGround === send;
      seen.modeInk = mode ? getComputedStyle(mode).color : "";
      seen.modeNotHalt = seen.modeInk !== halt;
      // The person picks the screen: it stays theirs through the next hook event.
      el("view-toggle-term").click();
      await settle();
      tell("hook:agent", { term, state: "working", agent: "claude", session: { id: "s-head-0001" }, resumable: true });
      await window.__PAINTED__();
      seen.screenKept = !paneChatOn(term);
      seen.whoShownOnScreen = getComputedStyle(head.querySelector(".pane-head-who")).display !== "none";
      const screenLines = [...host.querySelectorAll(".pane-head, .chat-head")].filter(shown);
      seen.headLinesOnScreen = screenLines.length;
      seen.screenLineHolds = screenLines[0] === head && head.contains(el("view-toggle")) && Boolean(head.querySelector(".pane-head-pick"));
      // The head names a tab of one pane, so its name bar keeps only its actions, and
      // the rename starts from the head's name (t-81525 C14).
      const named = tabOfTerm(term);
      named.paneNames = { ...(named.paneNames ?? {}), [term]: "Claude Agent Teams" };
      renderPanes(named);
      paintPaneHead(named, term);
      await window.__PAINTED__();
      const nameBar = document.querySelector(`.pane-slot[data-term="${term}"] > .pane-title-bar`);
      const nameWords = nameBar?.querySelector(".pane-title-text");
      seen.nameOnce = Boolean(nameWords) && getComputedStyle(nameWords).display === "none" &&
        getComputedStyle(nameBar).position === "absolute";
      head.querySelector(".pane-head-name")?.click();
      await window.__PAINTED__();
      const renaming = document.querySelector(`.pane-slot[data-term="${term}"] .pane-title-input`);
      seen.renameFromHead = Boolean(renaming) && renaming.checkVisibility();
      renaming?.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
      await window.__PAINTED__();
      // A second agent pane whose question is only on its screen opens on the screen.
      const other = await openTermTab({ placement: "tab" });
      await window.__PAINTED__();
      tell("hook:agent", { term: other, state: "needs-attention", agent: "codex", session: { id: "s-head-0002" }, resumable: false });
      await window.__PAINTED__();
      seen.askOnScreen = !paneChatOn(other);
      // What a conversation standing by default costs at rest: a pane whose agent waits is read
      // when a hook says something moved, not once a second; one at work is followed.
      const quiet = await openTermTab({ placement: "tab" });
      await window.__PAINTED__();
      tell("hook:agent", { term: quiet, state: "idle", agent: "claude", session: { id: "s-head-0003" }, resumable: true });
      await window.__PAINTED__();
      // The read the page owes at once, and the one quick follow after news (160 ms), are over.
      const settled = () => new Promise((done) => setTimeout(done, 400));
      await settled();
      seen.quietChat = paneChatOn(quiet);
      const atRest = reads.get(quiet) ?? 0;
      await new Promise((done) => setTimeout(done, 3200));
      seen.quietReads = (reads.get(quiet) ?? 0) - atRest;
      tell("hook:agent", { term: quiet, state: "working", agent: "claude", session: { id: "s-head-0003" }, resumable: true });
      await window.__PAINTED__();
      const atWork = reads.get(quiet) ?? 0;
      await new Promise((done) => setTimeout(done, 2600));
      seen.workingReads = (reads.get(quiet) ?? 0) - atWork;
      tell("hook:agent", { term: quiet, state: "idle", agent: "claude", session: { id: "s-head-0003" }, resumable: true });
      await window.__PAINTED__();
      await settled();
      const atEnd = reads.get(quiet) ?? 0;
      await new Promise((done) => setTimeout(done, 2200));
      seen.endedReads = (reads.get(quiet) ?? 0) - atEnd;
      // t-68069: a conversation no door named is said on the pane's own line
      // while the pane holds it, and a new conversation takes its plain line.
      const asked = await openTermTab({ placement: "tab" });
      await window.__PAINTED__();
      const report = (id) => tell("hook:agent", { term: asked, state: "working", agent: "claude", session: { id }, resumable: true });
      report("s-head-0009");
      await window.__PAINTED__();
      await settle();
      const askedLine = document.querySelector(`.pane-slot[data-term="${asked}"]`).closest(".panes").querySelector(":scope > .pane-head").__line;
      const pickOf = () => askedLine.querySelector(".pane-head-pick")?.textContent ?? "";
      seen.plainLine = pickOf();
      tell("pane:conversation", { term: asked, word: "picked", session: "s-head-0009", holder: null });
      await settle();
      seen.pickedLine = pickOf();
      const pickShown = () => getComputedStyle(askedLine.querySelector(".pane-head-pick")).display !== "none";
      seen.pickedShown = pickShown();
      seen.pickedInChat = Boolean(askedLine.closest(".chat-head-pane"));
      report("s-head-0010");
      await window.__PAINTED__();
      await settle();
      paintShownPaneHeads();
      seen.nextLine = pickOf();
      seen.nextShown = pickShown();
      // t-68069 P3-1, P3-2: the word about a new conversation goes when the
      // pane takes its first prompt or reports its conversation, and a word on
      // the line can be read whole from its tooltip.
      const tipOf = () => askedLine.querySelector(".pane-head-pick")?.getAttribute("data-tip") ?? "";
      const freshHead = async (term, sayFirst) => {
        // Only a pane known to hold an agent wears a head: a launch says so
        // before its process has said anything of its conversation.
        tell("hook:agent", { term, state: "idle", agent: "claude" });
        await window.__PAINTED__();
        await settle();
        tell("pane:conversation", { term, word: "fresh", session: null, holder: 7 });
        await settle();
        const line = document.querySelector(`.pane-slot[data-term="${term}"]`).closest(".panes").querySelector(":scope > .pane-head").__line;
        const pick = line.querySelector(".pane-head-pick");
        const before = { text: pick.textContent, tip: pick.getAttribute("data-tip") };
        tell("hook:agent", sayFirst);
        await window.__PAINTED__();
        await settle();
        paintShownPaneHeads();
        return { before, after: pick.textContent, afterTip: pick.getAttribute("data-tip") ?? "" };
      };
      seen.pickedTip = (tell("pane:conversation", { term: asked, word: "picked", session: "s-head-0010", holder: null }), await settle(), tipOf());
      const reporting = await openTermTab({ placement: "tab" });
      await window.__PAINTED__();
      seen.freshReported = await freshHead(reporting, { term: reporting, state: "idle", agent: "claude", session: { id: "s-head-0011" }, resumable: true });
      const prompted = await openTermTab({ placement: "tab" });
      await window.__PAINTED__();
      seen.freshPrompted = await freshHead(prompted, { term: prompted, state: "working", agent: "claude" });
      // t-68069 P3-6: a vault row whose conversation stands in a pane goes to
      // that pane and opens nothing; one that opens mounts what it was told.
      const tabsNow = () => document.querySelectorAll(".tab").length;
      const row = { agent: "claude", title: "vault-row" };
      setActiveTab(tabOfTerm(prompted).id);
      await window.__PAINTED__();
      const tabsBefore = tabsNow();
      const realMount = mountTermTab;
      let mounts = 0;
      mountTermTab = (...args) => {
        mounts += 1;
        return realMount(...args);
      };
      window.__ANSWER__.resume_vault_session = () => ({ term: asked, standing: true });
      await resumeVaultSession(row);
      await settle();
      seen.vaultStanding = { added: tabsNow() - tabsBefore, mounts, front: tabOfTerm(asked)?.id === activeTabId };
      mountTermTab = realMount;
      const before = tabsNow();
      const opened = 991_000;
      window.__ANSWER__.resume_vault_session = () => ({ term: opened, standing: false });
      await resumeVaultSession(row);
      await settle();
      seen.vaultOpened = { added: tabsNow() - before, mounted: Boolean(tabOfTerm(opened)) };
      delete window.__ANSWER__.resume_vault_session;
      return seen;
    }, TRANSCRIPT);
    ok(
      "an agent's terminal tab wears its own head above its panes, with the model, the state, the resumed conversation's line and the view switch",
      !seen.headBeforeAgent && seen.headFirst && seen.toggleInHead && seen.toggleOffTitlebar && seen.pickSlot &&
        seen.pick.includes("s-head-0001".slice(-4)) && seen.model.includes("claude-fable-5-1") && seen.state.length > 0,
      JSON.stringify(seen),
    );
    ok(
      "a conversation no door named is said on the pane's own line, and only while the pane holds it (t-68069)",
      seen.pickedLine !== seen.plainLine && seen.pickedLine.includes("0009") &&
        seen.nextLine.includes("0010") && !seen.nextLine.includes("0009") &&
        seen.pickedInChat && seen.pickedShown && !seen.nextShown,
      JSON.stringify({ plain: seen.plainLine, picked: seen.pickedLine, next: seen.nextLine, inChat: seen.pickedInChat, shown: seen.pickedShown, nextShown: seen.nextShown }),
    );
    ok(
      "the word about a new conversation goes with the first report or prompt, and any word reads whole in its tooltip (t-68069)",
      seen.pickedTip.includes("0010") && seen.pickedTip.length > "0010".length &&
        seen.freshReported.before.text.includes("7") && seen.freshReported.before.tip === seen.freshReported.before.text &&
        seen.freshReported.after.includes("0011") && !seen.freshReported.after.includes(seen.freshReported.before.text) &&
        seen.freshPrompted.before.text.length > 0 && seen.freshPrompted.after !== seen.freshPrompted.before.text,
      JSON.stringify({ tip: seen.pickedTip, reported: seen.freshReported, prompted: seen.freshPrompted }),
    );
    ok(
      "a vault row whose conversation stands in a pane goes to that pane, and one that opens mounts it (t-68069)",
      seen.vaultStanding.added === 0 && seen.vaultStanding.mounts === 0 && seen.vaultStanding.front && seen.vaultOpened.mounted,
      JSON.stringify({ standing: seen.vaultStanding, opened: seen.vaultOpened }),
    );
    ok(
      "a tab of one pane says its name once, in its head — the name bar keeps only its actions — and the head's name starts the rename (t-81525 C14)",
      seen.nameOnce && seen.renameFromHead,
      JSON.stringify({ nameOnce: seen.nameOnce, renameFromHead: seen.renameFromHead }),
    );
    ok(
      "the pane reads as its conversation by default, without a hand-over, and the person's pick of the screen survives the next hook",
      seen.chatByDefault && seen.chatPressed === "true" && seen.wires === 0 && seen.chatShown &&
        seen.screenKept && seen.whoShownOnScreen && seen.askOnScreen,
      JSON.stringify(seen),
    );
    ok(
      "the conversation wears one head line holding who, the model, the conversation's line and the 대화 | 터미널 switch; the screen wears the pane's",
      seen.headLinesInChat === 1 && seen.oneLineHolds && seen.switchOrder === "view-toggle-chat,view-toggle-term" &&
        seen.headLinesOnScreen === 1 && seen.screenLineHolds,
      JSON.stringify(seen),
    );
    ok(
      "a conversation standing by default reads nothing while its agent waits, follows it while it works, and stops again when the turn ends",
      seen.quietChat && seen.quietReads === 0 && seen.workingReads >= 2 && seen.endedReads === 0,
      JSON.stringify({ quietChat: seen.quietChat, quietReads: seen.quietReads, workingReads: seen.workingReads, endedReads: seen.endedReads }),
    );
    ok(
      "the answer follows the web reading size without dropping below the terminal size — in one column of its page's measure — 760 px, wider on a page of 1000 px or more (t-81786 P3-16) — at 1.65 line spacing (2026-11-08, decision 3) — code in a fixed-width chip, and the composer floats under that column",
      seen.termSize >= 12 && parseFloat(seen.proseSize) >= seen.termSize && seen.proseSize === `${seen.readingSize}px` &&
        Math.abs(parseFloat(seen.proseLine) - seen.readingSize * 1.65) < 0.05 && seen.turnWidth > 0 &&
        seen.measure > 0 && seen.turnWidth <= seen.measure && seen.columnWidth > seen.measure && /mono|Menlo|SF Mono/i.test(seen.codeFont) && seen.codeGround !== "rgba(0, 0, 0, 0)" &&
        seen.dockRadius === "20px" && seen.dockAligned,
      JSON.stringify(seen),
    );
    ok(
      "a session that asks no permission says so on the composer by a triangle and the CLI's own word, in no colour",
      seen.modeShown && seen.modeMark === "#i-alert" && seen.modeWords.includes("Bypass permissions") &&
        seen.sendNotHalt && seen.modeNotHalt,
      JSON.stringify({ modeShown: seen.modeShown, modeMark: seen.modeMark, modeWords: seen.modeWords, sendGround: seen.sendGround, modeInk: seen.modeInk }),
    );
  } finally { await page.close(); }
}

/* A login that changed makes Claude Code go on in a copy of the conversation, titled 「Branched session
 * (Branch 4)」: after the 2026-12-24 05:12 restart three of four tabs said that, and a second copy of one
 * conversation was opened from the CLI's own picker without a word.
 *
 *  - The mark is no name: a pane keeps the one it wore, and a pane that never had one is asked once for its
 *    conversation's — also when the title came before the hook that names the conversation.
 *  - A branch a person asked for (`/branch try-b`) wears the mark too, and its conversation answers with it.
 *  - A conversation another pane holds too says so with the way to that pane.
 *
 *   WINDOW_SUITES=pane-copied node ui/tests/window.mjs */
export async function testCopiedConversation(browser, origin, ok) {
  const { page } = await openWindowTestPage(browser, origin);
  try {
    const seen = await page.evaluate(async () => {
      const tell = (name, payload) => {
        for (const handler of window.__LISTENERS__[name] ?? []) handler({ payload });
      };
      const settle = async () => {
        await window.__PAINTED__();
        await new Promise((done) => setTimeout(done, 80));
      };
      const names = new Map();
      const asked = [];
      window.__ANSWER__.conversation_title = ({ term }) => {
        asked.push(term);
        return names.get(term) ?? null;
      };
      const title = (term, title) => tell("term:title", { term, title });
      const report = (term, id) =>
        tell("hook:agent", { term, state: "working", agent: "claude", session: { id }, resumable: true });
      const label = (term) => tabLabel(tabOfTerm(term));
      const seen = {};

      const worn = await openTermTab({ placement: "tab" });
      report(worn, "s-copy-0001");
      title(worn, "✳ Slow folder picker");
      seen.worn = label(worn);
      report(worn, "s-copy-0002");
      title(worn, "✳ Branched session (Branch 4)");
      await settle();
      seen.kept = label(worn);

      const back = await openTermTab({ placement: "tab" });
      names.set(back, "Release lane");
      title(back, "✳ Branched session (Branch)");
      seen.early = asked.filter((term) => term === back).length;
      report(back, "s-copy-0003");
      for (const mark of ["⠂", "✳", "⠐"]) title(back, `${mark} Branched session (Branch)`);
      await settle();
      seen.found = label(back);
      seen.asked = asked.filter((term) => term === back).length;
      title(back, "✳ Merge (Branch protection)");
      seen.own = label(back);

      const late = await openTermTab({ placement: "tab" });
      const said = () => paneChats.get(late).host.querySelector(".worker-name").textContent;
      window.__ANSWER__.pane_log = () => ({ found: true, turns: [], next: 0, start: 0 });
      let answer;
      names.set(late, new Promise((done) => { answer = done; }));
      title(late, "✳ Branched session (Branch 2)");
      report(late, "s-copy-0006");
      await settle();
      seen.nameless = said();
      answer("Release notes");
      await settle();
      await pollHelperPages();
      seen.head = said();

      const branch = await openTermTab({ placement: "tab" });
      report(branch, "s-copy-0004");
      title(branch, "✳ Slow folder picker");
      names.set(branch, "try-b (Branch)");
      report(branch, "s-copy-0005");
      for (const mark of ["✳", "⠂"]) {
        title(branch, `${mark} try-b (Branch)`);
        await settle();
      }
      seen.branch = label(branch);
      setActiveTab(tabOfTerm(back).id);

      seen.front = tabOfTerm(back).id === activeTabId;
      tell("pane:conversation", { term: back, word: "held", session: "s-copy-0001", holder: worn });
      await settle();
      const button = document.querySelector(".toast .toast-action");
      seen.says = button?.parentElement.textContent ?? "";
      button?.click();
      await settle();
      seen.went = tabOfTerm(worn).id === activeTabId;
      return { ...seen, number: String(worn) };
    });
    ok(
      "a copy of a conversation keeps the name the person knows: the one its pane wore, or its original's, asked for once",
      seen.worn === "Slow folder picker" && seen.kept === seen.worn && seen.early === 0 &&
        seen.found === "Release lane" && seen.asked === 1 && seen.own === "Merge (Branch protection)",
      JSON.stringify(seen),
    );
    ok(
      "a name that comes after its page was drawn is the page's name too",
      seen.nameless === "Claude" && seen.head === "Release notes",
      JSON.stringify(seen),
    );
    ok("a branch the person named keeps the name they gave it", seen.branch === "try-b (Branch)", JSON.stringify(seen));
    ok(
      "a conversation another pane holds too says which, and one press goes there",
      seen.front && seen.says.includes(seen.number) && seen.went,
      JSON.stringify(seen),
    );
  } finally { await page.close(); }
}

/* What the head says to a person with no pointer (t-81786 P3-10, P3-11,
 * P3-12). The conversation's count of what it did is a stop the keyboard
 * reaches — a focused stop shows its tooltip — and the family counts and
 * the session its tooltip holds are its name for a screen reader too. In
 * the conversation's head the pane head's session line stands aside
 * (t-81525 C14), so the count is where the session is said. The head's
 * name button says it renames. */
export async function testPaneHeadReach(browser, origin, ok) {
  const { page } = await openWindowTestPage(browser, origin);
  try {
    await page.setViewportSize({ width: 1440, height: 900 });
    const seen = await page.evaluate(async () => {
      const tell = (name, payload) => {
        for (const handler of window.__LISTENERS__[name] ?? []) handler({ payload });
      };
      const settle = () => new Promise((done) => setTimeout(done, 80));
      const turns = [
        { role: "user", text: "읽고 돌려 줘" },
        { role: "tool", text: "Read · a.rs", tool: { call_id: "r1", name: "Read", kind: "read", input: "a.rs", is_error: false } },
        { role: "tool_result", text: "fn a() {}", tool: { call_id: "r1", is_error: false } },
        { role: "tool", text: "Bash · cargo test", tool: { call_id: "b1", name: "Bash", kind: "bash", input: "cargo test", is_error: false } },
        { role: "tool_result", text: "failed", tool: { call_id: "b1", is_error: true } },
        { role: "assistant", text: "한 번 실패했습니다." },
      ];
      window.__ANSWER__.pane_log = (args) => ({ found: true, next: turns.length, turns: turns.slice(args.after ?? 0) });
      const term = await openTermTab({ placement: "tab" });
      const session = "s-reach-0123456789";
      tell("hook:agent", { term, state: "idle", agent: "claude", session: { id: session }, resumable: true });
      await window.__PAINTED__();
      await settle();
      await pollHelperPages();
      await window.__PAINTED__();
      const chat = document.querySelector(`.pane-slot[data-term="${term}"] .pane-chat`);
      chat?.querySelector(".chat-session-inspector > summary")?.click();
      const tally = chat?.querySelector(".chat-head .chat-tally");
      const pick = chat?.querySelector(".chat-head .pane-head-pick");
      const seen = {
        pickAside: pick ? getComputedStyle(pick).display === "none" : null,
        shown: Boolean(tally) && !tally.hidden,
        tip: tally?.dataset.tip ?? "",
        name: tally?.getAttribute("aria-label") ?? "",
        role: tally?.getAttribute("role") ?? null,
        tabStop: tally?.tabIndex === 0,
        owner: tally?.dataset.keyboardOwner === "true",
        line: [".chat-tally-total", ".chat-tally-failed"].map((part) => tally?.querySelector(part)?.textContent ?? "").join(" · "),
        session: t("paneHead.pick", "대화 {{session}}", { session }),
      };
      tally?.focus();
      seen.focused = document.activeElement === tally;
      const button = document.querySelector(".pane-head .pane-head-name");
      seen.nameButton = {
        words: button?.textContent ?? "",
        description: button?.getAttribute("aria-description") ?? null,
        owner: button?.dataset.keyboardOwner ?? null,
      };
      seen.rename = t("tree.menu.rename", "이름 바꾸기");
      seen.term = term;
      return seen;
    });
    // A real Enter on the name button renames — the field stands and holds the
    // keyboard — and the terminal behind the page hears nothing (t-81786 r1 P3-7).
    await page.evaluate(async (term) => {
      // The name button stands in the head of the terminal's own view; the
      // conversation's head carries the count instead.
      await setPaneChat(term, false);
      await window.__PAINTED__();
      window.__KEYS_TO_TERM__ = [];
      window.__ANSWER__.term_key = (args) => { window.__KEYS_TO_TERM__.push(args); return null; };
      window.__ANSWER__.term_write = (args) => { window.__KEYS_TO_TERM__.push(args); return null; };
      document.querySelector(".pane-head .pane-head-name")?.focus();
    }, seen.term);
    await page.keyboard.press("Enter");
    await page.waitForTimeout(150);
    const renaming = await page.evaluate(() => {
      const field = document.querySelector(".pane-slot .pane-title-input");
      return { field: field !== null, focused: field !== null && document.activeElement === field, toTerminal: window.__KEYS_TO_TERM__.length };
    });
    ok(
      "the session groups the totals and tool counts under one accessible name that the keyboard reaches",
      seen.shown && seen.tabStop && seen.owner && seen.focused && seen.role === "group" &&
        seen.tip.split(" · ").length >= 3 && seen.name === `${seen.line} · ${seen.tip}`,
      JSON.stringify(seen),
    );
    ok(
      "the pane head's name button says what a press does — it renames — to a screen reader, beside the name it shows, and takes its own keys (t-81786 P3-11)",
      seen.nameButton.words !== "" && seen.nameButton.description === seen.rename && seen.nameButton.owner === "true",
      JSON.stringify(seen.nameButton),
    );
    ok(
      "Enter pressed on the pane head's name button stands the name field and puts the keyboard in it — nothing goes to the terminal behind the page (t-81786 r1 P3-7, P3-11)",
      renaming.field && renaming.focused && renaming.toTerminal === 0,
      JSON.stringify(renaming),
    );
    ok(
      "in the conversation's head the session line stands aside and the count says the session instead — in its tooltip and in its name (t-81786 P3-12)",
      seen.pickAside === true && seen.tip.includes(seen.session) && seen.name.includes(seen.session),
      JSON.stringify({ pickAside: seen.pickAside, tip: seen.tip, name: seen.name, session: seen.session }),
    );
  } finally { await page.close(); }
}

/* What an agent's pane opens on is the person's (t-82038, 「나는 터미널이 편한데」):
 * the settings' terminal pane offers 대화 and 터미널 as two radios, and a pane
 * opened after the choice opens on that side. The choice is read once for each
 * pane, when it first runs an agent: a pane opened before a change keeps its
 * side, and the head's switch still turns any pane either way and keeps it
 * there. The authoritative snapshot repaints the radios and decides the next
 * pane.
 *
 *   WINDOW_SUITES=pane-first-view node ui/tests/window.mjs */
export async function testPaneFirstView(browser, origin, ok, outputDir) {
  const { page } = await openWindowTestPage(browser, origin);
  const shot = (name) => page.screenshot({ path: join(outputDir, `pane-first-view-${name}.png`) });
  try {
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.evaluate((transcript) => {
      window.__TELL__ = (name, payload) => {
        for (const handler of window.__LISTENERS__[name] ?? []) handler({ payload });
      };
      window.__ANSWER__.pane_log = (args) => ({ found: true, next: transcript.length, turns: transcript.slice(args.after ?? 0) });
      window.__FIRST_VIEW_CALLS__ = [];
      window.__ANSWER__.set_agent_pane_first_view = (args) => { window.__FIRST_VIEW_CALLS__.push(args); return null; };
      window.__WIRES__ = [];
      window.__ANSWER__.wire_start = (args) => { window.__WIRES__.push(args); return null; };
      window.__OPEN_AGENT_PANE__ = async (session) => {
        const term = await openTermTab({ placement: "tab" });
        await window.__PAINTED__();
        window.__TELL__("hook:agent", { term, state: "working", agent: "claude", session: { id: session }, resumable: true, model: "claude-fable-5-1" });
        await window.__PAINTED__();
        await new Promise((done) => setTimeout(done, 80));
        return term;
      };
      window.__AGAIN__ = async (term, session, state = "idle") => {
        window.__TELL__("hook:agent", { term, state, agent: "claude", session: { id: session }, resumable: true });
        await window.__PAINTED__();
        await new Promise((done) => setTimeout(done, 80));
      };
    }, TRANSCRIPT);
    const radios = () => page.evaluate(() => {
      const group = el("agent-pane-first-view");
      const all = [...group.querySelectorAll('input[type="radio"]')];
      return {
        shown: group.checkVisibility(),
        role: group.getAttribute("role"),
        look: group.className,
        legend: group.querySelector("legend")?.textContent.trim() ?? "",
        values: all.map((radio) => radio.value),
        names: all.map((radio) => radio.closest("label")?.textContent.trim() ?? ""),
        checked: all.find((radio) => radio.checked)?.value ?? null,
      };
    });
    // A report that comes before the first settings snapshot is on writes no side
    // on its pane (t-82038 r1 P3-1): the side is the person's, not the script's
    // default, so the pane waits and its next report reads what the snapshot says.
    const early = await page.evaluate(async () => {
      settingsSnapshotApplied = false;
      const term = await window.__OPEN_AGENT_PANE__("s-early-0001");
      const asked = { first: paneChats.get(term)?.firstView ?? null, chat: paneChatOn(term) };
      applySettingsSnapshot({ revision: settingsRevision + 1, agent_pane_first_view: "terminal" });
      await window.__AGAIN__(term, "s-early-0001", "working");
      const later = { first: paneChats.get(term)?.firstView ?? null, chat: paneChatOn(term) };
      applySettingsSnapshot({ revision: settingsRevision + 1, agent_pane_first_view: "conversation" });
      return { asked, later };
    });
    ok(
      "a pane's report that comes before the first settings snapshot is on writes no first view on the pane; its next report, after the snapshot, reads the person's side (terminal) and keeps it (t-82038 r1 P3-1)",
      early.asked.first === null && early.asked.chat === false && early.later.first === "terminal" && early.later.chat === false,
      JSON.stringify(early),
    );
    // A pane opened while the choice still says 대화 — everyone's default.
    const before = await page.evaluate(async () => {
      const term = await window.__OPEN_AGENT_PANE__("s-first-0001");
      return { term, chat: paneChatOn(term), view: agentPaneFirstView };
    });
    // The settings' terminal pane offers the two sides, 대화 checked.
    await page.evaluate(async () => {
      setSettingsOpen(true);
      showSettingsPane("terminal");
      await window.__PAINTED__();
    });
    const offered = await radios();
    // Like its neighbouring radios: the update policy's fieldset and option look.
    const look = await page.evaluate(() => {
      const option = el("agent-pane-first-view").querySelector("label");
      const neighbour = el("update-policy").querySelector("label");
      const box = (node) => getComputedStyle(node);
      return {
        option: option.className,
        same: ["display", "gap", "fontSize", "color", "alignItems"].every((key) => box(option)[key] === box(neighbour)[key]),
      };
    });
    await page.locator('#agent-pane-first-view input[value="terminal"]').check();
    const chosen = await radios();
    await page.locator('#agent-pane-first-view').scrollIntoViewIfNeeded();
    // The radios ease between their two looks; the picture is taken at rest.
    await page.waitForTimeout(400);
    await shot("settings");
    const sent = await page.evaluate(() => window.__FIRST_VIEW_CALLS__.slice());
    // Panes opened after the choice open on their terminal and stay there
    // through the agent's next reports; the pane opened before keeps its
    // conversation.
    const after = await page.evaluate(async (first) => {
      setSettingsOpen(false);
      await window.__PAINTED__();
      const term = await window.__OPEN_AGENT_PANE__("s-first-0002");
      const seen = {
        term,
        chat: paneChatOn(term),
        termPressed: el("view-toggle-term").getAttribute("aria-pressed"),
        chatPressed: el("view-toggle-chat").getAttribute("aria-pressed"),
        toggleShown: !el("view-toggle").hidden,
      };
      await window.__AGAIN__(term, "s-first-0002", "idle");
      await window.__AGAIN__(term, "s-first-0002", "working");
      seen.keptTerminal = !paneChatOn(term);
      await window.__AGAIN__(first, "s-first-0001", "working");
      seen.beforeKept = paneChatOn(first);
      return seen;
    }, before.term);
    await page.evaluate(() => window.__PAINTED__());
    await shot("pane");
    // The head's switch turns the terminal pane to its conversation, and the
    // person's pick survives the next report.
    const turned = await page.evaluate(async (term) => {
      el("view-toggle-chat").click();
      await window.__PAINTED__();
      await window.__AGAIN__(term, "s-first-0002", "idle");
      return { chat: paneChatOn(term), chatPressed: el("view-toggle-chat").getAttribute("aria-pressed") };
    }, after.term);
    // One more pane on its terminal, left alone; then the authoritative snapshot
    // says 대화 again: the radios follow it, the next pane opens on its
    // conversation, and the pane left alone stays on its terminal.
    const back = await page.evaluate(async () => {
      const alone = await window.__OPEN_AGENT_PANE__("s-first-0003");
      const aloneAtFirst = paneChatOn(alone);
      applySettingsSnapshot({ revision: settingsRevision + 1, agent_pane_first_view: "conversation" });
      await window.__PAINTED__();
      const checked = [...el("agent-pane-first-view").querySelectorAll("input")].find((radio) => radio.checked)?.value ?? null;
      const next = await window.__OPEN_AGENT_PANE__("s-first-0004");
      await window.__AGAIN__(alone, "s-first-0003", "working");
      // A word the core does not take reads as the conversation.
      applySettingsSnapshot({ revision: settingsRevision + 1, agent_pane_first_view: "screen" });
      return {
        aloneAtFirst,
        checked,
        view: agentPaneFirstView,
        nextChat: paneChatOn(next),
        aloneKept: !paneChatOn(alone),
        unknownRead: agentPaneFirstView,
      };
    });
    const wires = await page.evaluate(() => window.__WIRES__.length);
    ok(
      "the settings' terminal pane offers an agent pane's first view as two radios, 대화 and 터미널, 대화 checked for a person who never chose, in its neighbouring radios' look",
      offered.shown && offered.role === "radiogroup" && offered.look === "update-policy" && offered.legend !== "" &&
        offered.values.join(",") === "conversation,terminal" && offered.names.every((name) => name !== "") &&
        offered.checked === "conversation" && look.option === "update-policy-option" && look.same,
      JSON.stringify({ offered, look }),
    );
    ok(
      "choosing 터미널 checks it at once and sends the one setting write, with the core's word",
      chosen.checked === "terminal" && sent.length === 1 && sent[0].view === "terminal",
      JSON.stringify({ chosen, sent }),
    );
    ok(
      "a pane opened after 터미널 is chosen opens on its terminal and stays there through its agent's next reports; the pane opened before keeps its conversation",
      before.chat && before.view === "conversation" && !after.chat && after.termPressed === "true" &&
        after.chatPressed === "false" && after.toggleShown && after.keptTerminal && after.beforeKept,
      JSON.stringify({ before, after }),
    );
    ok(
      "the head's 대화 switch still turns a pane opened on its terminal to its conversation, and the pick survives the next report",
      turned.chat && turned.chatPressed === "true",
      JSON.stringify(turned),
    );
    ok(
      "the authoritative snapshot repaints the radios and decides the next pane; a pane already open keeps the side it opened on, and an unknown word reads as 대화",
      !back.aloneAtFirst && back.checked === "conversation" && back.view === "conversation" && back.nextChat &&
        back.aloneKept && back.unknownRead === "conversation",
      JSON.stringify({ ...back, wires }),
    );

    /* t-84799 B6b: an agent that left its pane — the backend saw the shell take the terminal back, the hook word
     * `idle` — leaves no head and no switch on a pane that shows its screen; a conversation standing over the
     * screen keeps its head, which is the way back; the agent's next word brings the head back. */
    const left = await page.evaluate(async () => {
      applySettingsSnapshot({ revision: settingsRevision + 1, agent_pane_first_view: "terminal" });
      await window.__PAINTED__();
      const seen = {};
      const headOf = (term) => {
        const tab = tabOfTerm(term);
        const head = paneHeads.get(tab.id);
        return Boolean(head) && !head.hidden && head.getClientRects().length > 0;
      };
      const screenTerm = await window.__OPEN_AGENT_PANE__("s-left-0001");
      seen.screenBefore = { head: headOf(screenTerm), toggle: !el("view-toggle").hidden, chat: paneChatOn(screenTerm) };
      const named = (term) => document.querySelector(`.pane-slot[data-term="${term}"]`)?.classList.contains("is-named-above") === true;
      seen.namedBefore = named(screenTerm);
      await window.__AGAIN__(screenTerm, "s-left-0001", "idle");
      seen.screenAfter = { head: headOf(screenTerm), toggle: !el("view-toggle").hidden };
      // The name bar says the pane's name again once the head that named it is gone (r2 P3-5).
      seen.namedAfter = named(screenTerm);
      await window.__AGAIN__(screenTerm, "s-left-0001", "working");
      seen.screenBack = { head: headOf(screenTerm), toggle: !el("view-toggle").hidden };
      seen.namedBack = named(screenTerm);
      el("view-toggle-chat").click();
      await window.__PAINTED__();
      await window.__AGAIN__(screenTerm, "s-left-0001", "idle");
      seen.chatKept = { chat: paneChatOn(screenTerm), toggle: !el("view-toggle").hidden, pressed: el("view-toggle-chat").getAttribute("aria-pressed") };
      // The person turns to the screen from the conversation of an agent that left: the way back stays (r2 P3-5).
      el("view-toggle-term").click();
      await window.__PAINTED__();
      seen.toScreen = { chat: paneChatOn(screenTerm), head: headOf(screenTerm), toggle: !el("view-toggle").hidden };
      el("view-toggle-chat").click();
      await window.__PAINTED__();
      seen.backToChat = { chat: paneChatOn(screenTerm), toggle: !el("view-toggle").hidden };
      return seen;
    });
    ok(
      "a pane whose agent left shows no agent head on its screen while keeping the universal view toggle, keeps the head under a conversation (the way back), and the agent's next word brings the head back",
      left.screenBefore.head && left.screenBefore.toggle && !left.screenBefore.chat &&
        !left.screenAfter.head && left.screenAfter.toggle && left.screenBack.head && left.screenBack.toggle &&
        left.chatKept.chat && left.chatKept.toggle && left.chatKept.pressed === "true" &&
        left.namedBefore && !left.namedAfter && left.namedBack,
      JSON.stringify(left),
    );
    ok(
      "a conversation the person has had on a pane keeps the head and the switch while the agent is gone, so 터미널 can be undone with 대화 (r2 P3-5)",
      !left.toScreen.chat && left.toScreen.head && left.toScreen.toggle && left.backToChat.chat && left.backToChat.toggle,
      JSON.stringify({ toScreen: left.toScreen, backToChat: left.backToChat }),
    );

    /* r2 P2-4: in a tab split between an agent's pane and a plain shell, choosing the shell does not take the head down — it
     * stays while any pane of the tab wears an agent — so picking a pane never resizes the panes (no term_resize) and the
     * agent's TUI is not redrawn at every click. */
    const split = await page.evaluate(async () => {
      const seen = {};
      const resizes = [];
      window.__ANSWER__.term_resize = (args) => { resizes.push(args.term); return null; };
      const agentTerm = await window.__OPEN_AGENT_PANE__("s-split-0001");
      await splitActivePane("vertical");
      await window.__PAINTED__();
      const tab = tabOfTerm(agentTerm);
      const shellTerm = paneLeaves(tab.layout).find((term) => term !== agentTerm);
      const headShown = () => {
        const head = paneHeads.get(tab.id);
        return Boolean(head) && !head.hidden && head.getClientRects().length > 0;
      };
      tab.activePane = agentTerm;
      paintShownPaneHeads();
      await window.__PAINTED__();
      await new Promise((done) => setTimeout(done, 120));
      seen.leaves = paneLeaves(tab.layout).length;
      seen.headAtFirst = headShown();
      const before = resizes.length;
      const heads = [];
      for (const term of [shellTerm, agentTerm, shellTerm, agentTerm]) {
        tab.activePane = term;
        paintShownPaneHeads();
        await window.__PAINTED__();
        heads.push(headShown());
      }
      seen.heads = heads;
      seen.resizes = resizes.length - before;
      // A tab with no agent in any pane takes the head down, as before.
      return seen;
    });
    ok(
      "choosing between an agent's pane and a plain shell in one tab leaves the head standing and sends no term_resize",
      split.leaves === 2 && split.headAtFirst && split.heads.every(Boolean) && split.resizes === 0,
      JSON.stringify(split),
    );
  } finally { await page.close(); }
}
