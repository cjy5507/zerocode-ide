/* What one press in the Artifacts tab does (t-134792): the person reported lag when a card is pressed for its detail, and
 * the window's own engine (WKWebView) showed where it came from — numbers in reports/artifact-lag-1128/REPORT.md.
 *
 * The checks are about structure, never a budget in ms:
 *   1. a press with the reader already open moves the selection mark on the two cards it changes and dresses no card, and
 *      reads no layout while the press and its preview run (an earlier `drawer.scrollTop = 0` and the card grid's
 *      `clientWidth` made the engine lay out the reader inside the press);
 *   2. a long report stands its first blocks in the press and the rest frame by frame — the first frame holds at most the
 *      token's count of blocks and fewer than all — and ends with every block of a whole render and an outline of every
 *      heading; the outline measures the body after a frame has laid it out, never inside the press;
 *   3. a long evidence text without a digest stands one slice in the press and the rest frame by frame, and ends as the
 *      whole text;
 *   4. a re-read of the catalog (`artifacts:changed`) whose rows did not change keeps every row object, writes nothing into
 *      the cards or the reader; a row that changed is dressed again, and so is a row whose file vanished;
 *   5. a long report draws its ```mermaid fences as diagrams, the one past its first blocks too: the window's one watcher of
 *      fences answers a block that is outside the document at once, as not shown, and lets it go for good — in WebKit and
 *      in Chromium alike (reports/artifact-lag-1128/round2/io-detached-*.log) — so a fence is watched once it stands;
 *   6. a press while a long body is still standing ends with the new card's body only — nothing of the body it left;
 *   7. a press right after the person scrolled the reader, or jumped in its outline, stands the new card from its top: the
 *      scroll event comes in the next frame, so the press itself cannot know it yet;
 *   8. a report that stands whole stands its outline in the press, from its headings alone — the first frame already holds
 *      the strip — and the frame's layout only says whether the body is long enough to keep it: an outline stood after the
 *      layout put a second layout into that frame, which then overran its interval in the Chromium harness (120 Hz) and
 *      lost the next frame. A short report with two headings ends without one.
 *
 * Everything in the fixture is synthetic. Every read of the page is defensive (`?.`, `?? null`): on a tree without the
 * change the checks fail at their assertions, one line each, and the suite runs to its end.
 *
 *   WINDOW_SUITES=artifact-press node ui/tests/window.mjs */
import { openWindowTestPage, recordBootPhases, waitBootSettled } from "./window-boot.mjs";
import { REAL_WINDOW } from "./artifact-cards.mjs";

/* The fixture: short reports, two long ones of many blocks, and an evidence log without a digest that is several of the
 * reader's text slices long. The backend answers every listing with fresh objects, as the IPC does. */
function standPress(page) {
  return page.evaluate(async () => {
    // Two days back: a card of today says how long ago in words that move with the clock (「3분 전」), and a re-read that
    // changed nothing must not be charged with a minute that passed. Older rows say a day and a time, which hold still.
    const now = Date.now() - 2 * 24 * 60 * 60 * 1000;
    const minute = 60 * 1000;
    const words = "닫을 때 큐에 남은 일을 비우고 비운 수를 돌려준다 호출한 쪽은 그 수를 기록에 남긴다 ";
    const short = (title) => `# ${title}\n\n${words.repeat(4)}\n\n- 항목 하나 \`ui/shell-doc.js:12\`\n- 항목 둘\n`;
    // A report of a title and `count` sections, four top-level blocks each.
    const sections = (title, count) => [`# ${title}`, "", words.repeat(3), ""].concat(Array.from({ length: count }, (unused, at) => [
      `## ${at + 1}. 합성 절`, "", `${words.repeat(4)} \`crates/zerocode-shell/src/artifact_runtime.rs:${100 + at}\``, "",
      `- 항목 하나 \`ui/shell-doc.js:${1000 + at}\``, `- 항목 둘 ${at}`, "", words.repeat(6), "",
    ].join("\n"))).join("\n");
    // A long report: a hundred sections — about four hundred top-level blocks.
    const long = (title) => sections(title, 100);
    // A report of fifteen sections — about sixty blocks, fewer than the reader's first blocks, so it stands whole in the
    // press, and longer than two screens of the reader, so it has an outline.
    const middle = (title) => sections(title, 15);
    // Two headings in a body shorter than two screens: no outline.
    const pair = (title) => `# ${title}\n\n${words.repeat(2)}\n\n## 둘째 절\n\n${words.repeat(2)}\n`;
    // The same long report with a diagram among its first blocks (before section 4, block 14) and one far past them (before
    // section 61, block 243). Each fence names its box, so a check can tell which one was drawn.
    const fence = (label) => ["```mermaid", "flowchart LR", `  A[${label}] --> B[다음 단계]`, "```", ""].join("\n");
    const charted = (title) => long(title)
      .replace("## 4. 합성 절", `${fence("앞-그림")}\n## 4. 합성 절`)
      .replace("## 61. 합성 절", `${fence("뒤-그림")}\n## 61. 합성 절`);
    const line = (n) => JSON.stringify({ n, verb: "click", target: "button '저장'", ok: n % 13 !== 0, ms: (n * 37) % 1800 });
    let raw = "";
    for (let n = 0; raw.length < 200 * 1024; n += 1) raw += `${line(n)}\n`;
    const rows = [];
    const row = (id, kind, at, fields = {}) => rows.push({
      id, kind, title: fields.title ?? `${id} — 합성`, path: `/data/artifacts/run/${id}/${kind === "evidence" ? "steps.log" : "REPORT.md"}`,
      bytes: fields.bytes ?? 4096, created_ms: now - at * minute, modified_ms: now - at * minute,
      origin: { run: "run-1", task: `t-${700 + (at % 3)}`, worker: `w-${at}` }, tags: [],
      preview: { kind: kind === "evidence" ? "text" : "markdown", text: words.repeat(2) },
      source: kind === "evidence" ? "evidence" : "worker_report",
      ...(kind === "report" ? { subtype: "report" } : {}),
    });
    // Newest first, so the cards a check presses stand at the top of the one column the open reader leaves.
    row("r-long-1", "report", 0, { bytes: 120_000 });
    row("r-long-2", "report", 1, { bytes: 120_000 });
    for (let at = 0; at < 10; at += 1) row(`r-${at}`, "report", at + 2);
    row("e-raw", "evidence", 12, { bytes: raw.length });
    row("r-chart", "report", 13, { bytes: 120_000 });
    row("r-middle", "report", 14, { bytes: 20_000 });
    row("r-pair", "report", 15, { bytes: 1_000 });
    const held = (window.__PRESS__ = { rows, missing: new Set(), lists: 0, long, raw, texts: new Map() });
    const bodies = { "r-chart": charted, "r-long-1": long, "r-long-2": long, "r-middle": middle, "r-pair": pair };
    for (const one of rows) {
      if (one.kind === "evidence") held.texts.set(one.id, { kind: "text", text: raw, bytes: raw.length, truncated: false });
      else held.texts.set(one.id, { kind: "markdown", text: (bodies[one.id] ?? short)(one.title), bytes: one.bytes, truncated: false });
    }
    window.__ANSWER__.artifacts_list = () => {
      held.lists += 1;
      // Fresh objects every time, as a listing that crossed the IPC is.
      const fresh = JSON.parse(JSON.stringify(held.rows));
      return {
        rows: fresh, total: fresh.length, truncated: false, missing: fresh.filter((one) => held.missing.has(one.id)).map((one) => one.id),
        missing_total: held.missing.size, retention_days: 30,
        thumb: { width: 320, height: 240, queue_max: 2, cache_bytes: 16 * 1024 * 1024, timeout_ms: 8000 },
      };
    };
    window.__ANSWER__.artifact_preview = (args) => held.texts.get(args.id) ?? { kind: "none", bytes: 0, truncated: false };
    // A diagram's layout, answered here as artifact-diagrams.mjs does (the layout itself is tested in Rust): one box that
    // carries the fence's label.
    held.diagramsAsked = [];
    window.__ANSWER__.render_mermaid = ({ source }) => {
      const label = /\[([^\]]+)\]/.exec(source)?.[1] ?? "";
      held.diagramsAsked.push(label);
      return {
        drawing: {
          width: 300, height: 120,
          marks: [
            { mark: "rect", x: 10, y: 30, width: 200, height: 60, radius: 4, class: "mmd-node" },
            { mark: "text", x: 110, y: 65, text: label, class: "mmd-label", anchor: "middle" },
          ],
        },
        undrawn: null,
      };
    };
    window.__ANSWER__.artifact_tasks = () => ({ tasks: [], total: 0, truncated: false, unlinked: null });
    window.__ANSWER__.artifact_counts = () => ({ total: rows.length, by_worker: {}, by_task: {}, by_run: {}, by_worktree: {}, by_automation: {}, report_by_worker: {} });
    dropTab("artifacts");
    artifactFilter.tab = "reports";
    artifactFilter.project = ARTIFACT_ALL_PROJECTS;
    artifactFilter.origin = null;
    artifactFilter.showMissing = false;
    artifactTabPicked = true;
    artifactSelectedId = null;
    el("nav-artifacts").click();
    for (let beat = 0; beat < 600 && (artifactAsking || artifactRows.size === 0); beat += 1) {
      await new Promise((next) => requestAnimationFrame(next));
    }
    await window.__PAINTED__();

    /* The layout reads a press may make, counted while `held.counting` is on: every getter or setter that makes the
     * engine lay the page out before it answers. Installed once for the page. */
    held.counting = false;
    held.reads = [];
    const count = (proto, name, kind) => {
      const own = Object.getOwnPropertyDescriptor(proto, name);
      if (!own) return;
      const wrap = (fn) => function countedRead(...asked) {
        if (held.counting) held.reads.push(`${name}${kind === "set" ? "=" : ""}`);
        return fn.apply(this, asked);
      };
      if (kind === "method") Object.defineProperty(proto, name, { ...own, value: wrap(own.value) });
      else if (kind === "get") Object.defineProperty(proto, name, { ...own, get: wrap(own.get) });
      else Object.defineProperty(proto, name, { ...own, set: wrap(own.set) });
    };
    for (const name of ["scrollTop", "scrollLeft"]) {
      count(Element.prototype, name, "get");
      count(Element.prototype, name, "set");
    }
    for (const name of ["clientWidth", "clientHeight", "scrollWidth", "scrollHeight"]) count(Element.prototype, name, "get");
    for (const name of ["offsetWidth", "offsetHeight", "offsetTop", "offsetLeft"]) count(HTMLElement.prototype, name, "get");
    for (const name of ["getBoundingClientRect", "getClientRects"]) count(Element.prototype, name, "method");
    held.dressed = 0;
    const dress = window.dressArtifactCard;
    window.dressArtifactCard = function countedDress(...asked) {
      if (held.counting) held.dressed += 1;
      return dress.apply(this, asked);
    };
    /* One press, read at the first frame after it: a frame callback asked for before the press runs before any the press
     * asks for, so what it sees is the press and its preview (they finish in the press's own microtasks here). */
    held.press = (act) => new Promise((done) => {
      held.reads = [];
      held.dressed = 0;
      held.counting = true;
      requestAnimationFrame(() => {
        held.counting = false;
        const view = artifactsView();
        const md = view?.querySelector(".artifact-preview-md") ?? null;
        const text = view?.querySelector(".artifact-preview-text") ?? null;
        const strip = view?.querySelector(".artifact-outline") ?? null;
        done({
          reads: held.reads.slice(), dressed: held.dressed,
          blocks: md && !md.hidden ? md.childElementCount : null,
          firstText: text && !text.hidden ? text.firstChild?.nodeValue?.length ?? 0 : null,
          wholeText: text && !text.hidden ? text.textContent.length : null,
          outline: strip ? !strip.hidden : null,
          outlineItems: strip?.querySelectorAll(".artifact-outline-list button").length ?? null,
        });
      });
      act();
    });
    held.settle = async () => {
      for (let beat = 0; beat < 240; beat += 1) {
        const md = artifactsView()?.querySelector(".artifact-preview-md");
        const text = artifactsView()?.querySelector(".artifact-preview-text");
        if (!artifactAsking && !md?._landing && !text?._landing) break;
        await new Promise((next) => requestAnimationFrame(next));
      }
      await window.__PAINTED__();
      await new Promise((done) => setTimeout(done, 60));
    };
    held.card = (id) => artifactsView()?.querySelector(`.artifact-card[data-id="${CSS.escape(id)}"]`) ?? null;
    return { rows: rows.length };
  });
}

export async function testArtifactPress(browser, origin, ok) {
  const { page, faults } = await openWindowTestPage(browser, origin, { before: recordBootPhases });
  try {
    await page.setViewportSize(REAL_WINDOW);
    await waitBootSettled(page);
    await standPress(page);

    /* ---- 1. a press with the reader open ---------------------------------------------------------------------------- */
    const swap = await page.evaluate(async () => {
      const held = window.__PRESS__;
      const view = artifactsView();
      held.card("r-0")?.click();
      await held.settle();
      const seen = { standing: view?.querySelectorAll(".artifact-card").length ?? 0 };
      const read = await held.press(() => held.card("r-1")?.click());
      await held.settle();
      seen.read = read;
      seen.selected = [...(view?.querySelectorAll(".artifact-card.is-selected") ?? [])].map((one) => one.dataset.id);
      seen.ariaSelected = [...(view?.querySelectorAll('.artifact-card[aria-selected="true"]') ?? [])].map((one) => one.dataset.id);
      seen.reader = view?.querySelector(".artifacts-detail")?.dataset.artifactId ?? null;
      seen.title = view?.querySelector(".artifact-preview-md .md-head")?.textContent ?? null;
      return seen;
    });
    ok(
      "a press with the reader open moves the selection mark and dresses no card: only the pressed card is selected, and no card was dressed again",
      swap.standing > 2 && swap.read.dressed === 0 && swap.selected.join() === "r-1" && swap.ariaSelected.join() === "r-1"
        && swap.reader === "r-1" && typeof swap.title === "string" && swap.title.startsWith("r-1"),
      JSON.stringify({ standing: swap.standing, dressed: swap.read.dressed, selected: swap.selected, aria: swap.ariaSelected, reader: swap.reader, title: swap.title }),
    );
    ok(
      "a press with the reader open reads no layout while it and its preview run",
      swap.read.reads.length === 0,
      JSON.stringify({ reads: swap.read.reads }),
    );

    /* ---- 2. a long report, first blocks first ----------------------------------------------------------------------- */
    const long = await page.evaluate(async () => {
      const held = window.__PRESS__;
      const view = artifactsView();
      const first = Number.parseFloat(getComputedStyle(view).getPropertyValue("--artifact-reader-first-blocks"));
      // What a whole render of the same text holds — the reader's body must end exactly so.
      const whole = document.createElement("div");
      paintMarkdownView(whole, held.texts.get("r-long-1").text);
      splitArtifactCodePaths(whole);
      const read = await held.press(() => held.card("r-long-1")?.click());
      await held.settle();
      const md = view?.querySelector(".artifact-preview-md");
      const strip = view?.querySelector(".artifact-outline");
      return {
        first, read, total: whole.childElementCount, heads: whole.querySelectorAll(".md-head").length,
        endBlocks: md?.childElementCount ?? null, endSame: md?.textContent === whole.textContent,
        outlineShown: Boolean(strip) && !strip.hidden,
        outlineItems: strip?.querySelectorAll(".artifact-outline-list button").length ?? null,
      };
    });
    ok(
      "a long report stands at most the token's first blocks in the press, fewer than all, and the rest arrive frame by frame",
      Number.isFinite(long.first) && long.first > 0 && typeof long.read.blocks === "number"
        && long.read.blocks > 0 && long.read.blocks <= long.first && long.read.blocks < long.total,
      JSON.stringify({ first: long.first, atFirstFrame: long.read.blocks, total: long.total }),
    );
    ok(
      "a long report ends as a whole render — every block and the same text — with an outline of every heading",
      long.endBlocks === long.total && long.endSame === true && long.outlineShown === true && long.outlineItems === long.heads,
      JSON.stringify({ endBlocks: long.endBlocks, total: long.total, same: long.endSame, outline: long.outlineShown, items: long.outlineItems, heads: long.heads }),
    );
    ok(
      "a press on a long report with the reader open reads no layout while it and its preview run",
      long.read.reads.length === 0,
      JSON.stringify({ reads: long.read.reads }),
    );

    /* ---- 3. a long evidence text, one slice first ------------------------------------------------------------------- */
    const text = await page.evaluate(async () => {
      const held = window.__PRESS__;
      const view = artifactsView();
      const slice = Number.parseFloat(getComputedStyle(view).getPropertyValue("--artifact-reader-text-slice"));
      const read = await held.press(() => selectArtifact(view, "e-raw"));
      await held.settle();
      const pre = view?.querySelector(".artifact-preview-text");
      return { slice, read, total: held.raw.length, endSame: pre?.textContent === held.raw };
    });
    ok(
      "a long evidence text without a digest stands one slice in the press — at most the token's characters, fewer than all — and ends as the whole text",
      Number.isFinite(text.slice) && text.slice > 0 && typeof text.read.firstText === "number" && text.read.firstText > 0
        && text.read.firstText <= text.slice && text.read.wholeText < text.total && text.endSame === true,
      JSON.stringify({ slice: text.slice, firstText: text.read.firstText, atFirstFrame: text.read.wholeText, total: text.total, same: text.endSame }),
    );

    /* ---- 4. a re-read whose rows did not change, then one that did --------------------------------------------------- */
    const reread = await page.evaluate(async () => {
      const held = window.__PRESS__;
      const view = artifactsView();
      selectArtifact(view, "r-1");
      await held.settle();
      const before = new Map(artifactRows);
      const watch = (root) => {
        const written = [];
        const observer = new MutationObserver((records) => written.push(...records.map((one) => `${one.target.className || one.target.nodeName}:${one.attributeName ?? one.type}`)));
        if (root) observer.observe(root, { subtree: true, childList: true, characterData: true, attributes: true });
        return () => {
          written.push(...observer.takeRecords().map((one) => `${one.target.className || one.target.nodeName}:${one.attributeName ?? one.type}`));
          observer.disconnect();
          return written;
        };
      };
      const fire = async () => {
        const lists = held.lists;
        for (const handler of window.__LISTENERS__["artifacts:changed"] ?? []) handler({ payload: null });
        for (let beat = 0; beat < 240 && (held.lists === lists || artifactAsking); beat += 1) {
          await new Promise((next) => requestAnimationFrame(next));
        }
        await held.settle();
      };
      const seen = {};
      let stopCards = watch(view?.querySelector(".artifacts-cards"));
      let stopReader = watch(view?.querySelector(".artifacts-drawer"));
      await fire();
      seen.cardWrites = stopCards();
      seen.readerWrites = stopReader();
      seen.kept = [...before].filter(([id, one]) => artifactRows.get(id) === one).length;
      seen.held = before.size;
      // One row's title changes and another's file vanishes: those two cards are dressed again, the rest are not.
      const renamed = held.rows.find((one) => one.id === "r-0");
      renamed.title = "r-0 — 새 제목";
      held.missing.add("r-2");
      artifactFilter.showMissing = true;
      stopCards = watch(view?.querySelector(".artifacts-cards"));
      await fire();
      const written = stopCards();
      seen.renamedTitle = held.card("r-0")?.querySelector(".artifact-card-title")?.textContent ?? null;
      seen.vanished = held.card("r-2")?.classList.contains("is-missing") ?? null;
      seen.keptAfter = ["r-long-1", "r-1", "r-3"].filter((id) => artifactRows.get(id) === before.get(id)).length;
      seen.renamedKept = artifactRows.get("r-0") === before.get("r-0");
      seen.otherCardWrites = written.length;
      return seen;
    });
    ok(
      "a re-read whose rows did not change keeps every row object and writes nothing into the cards or the reader",
      reread.held > 0 && reread.kept === reread.held && reread.cardWrites.length === 0 && reread.readerWrites.length === 0,
      JSON.stringify({ kept: reread.kept, held: reread.held, cardWrites: reread.cardWrites.slice(0, 8), cardWriteCount: reread.cardWrites.length, readerWrites: reread.readerWrites.slice(0, 8), readerWriteCount: reread.readerWrites.length }),
    );
    ok(
      "a re-read still dresses what changed: a renamed row takes its new title and a row whose file vanished is marked, while unchanged rows keep their objects",
      reread.renamedTitle === "r-0 — 새 제목" && reread.vanished === true && reread.renamedKept === false && reread.keptAfter === 3,
      JSON.stringify({ title: reread.renamedTitle, vanished: reread.vanished, renamedKept: reread.renamedKept, keptAfter: reread.keptAfter, writes: reread.otherCardWrites }),
    );

    /* ---- 5. a long report's diagrams, the one past its first blocks too --------------------------------------------- */
    const chart = await page.evaluate(async () => {
      const held = window.__PRESS__;
      const view = artifactsView();
      const first = Number.parseFloat(getComputedStyle(view).getPropertyValue("--artifact-reader-first-blocks"));
      const md = view?.querySelector(".artifact-preview-md") ?? null;
      selectArtifact(view, "r-chart");
      await held.settle();
      const read = () => {
        const blocks = [...(md?.querySelectorAll(".mmd-block") ?? [])];
        return {
          drawn: blocks.flatMap((block) => [...block.querySelectorAll("svg.mmd text.mmd-label")].map((label) => label.textContent)),
          code: md?.querySelectorAll('pre.md-block[data-language="mermaid"]').length ?? null,
          // Where each diagram's block stands among the body's blocks.
          at: blocks.map((block) => [...(md?.children ?? [])].indexOf(block)),
        };
      };
      for (let beat = 0; beat < 240 && read().drawn.length < 2; beat += 1) await new Promise((next) => requestAnimationFrame(next));
      return { first, ...read(), asked: held.diagramsAsked.slice(), reader: view?.querySelector(".artifacts-detail")?.dataset.artifactId ?? null };
    });
    ok(
      "a long report draws its mermaid fences as diagrams — the one among its first blocks and the one past them — and leaves no fence as code",
      chart.reader === "r-chart" && chart.drawn.includes("앞-그림") && chart.drawn.includes("뒤-그림") && chart.code === 0
        && chart.at.length === 2 && chart.at[0] >= 0 && chart.at[0] < chart.first && chart.at[1] >= chart.first,
      JSON.stringify({ drawn: chart.drawn, code: chart.code, at: chart.at, first: chart.first, asked: chart.asked }),
    );

    /* ---- 6. a press while a long body is still standing ----------------------------------------------------------- */
    const midway = await page.evaluate(async () => {
      const held = window.__PRESS__;
      const view = artifactsView();
      const md = view?.querySelector(".artifact-preview-md") ?? null;
      // What a whole render of one report holds — the reader's body must end exactly so.
      const whole = (id) => {
        const body = document.createElement("div");
        paintMarkdown(body, held.texts.get(id).text);
        splitArtifactCodePaths(body);
        return body;
      };
      // Press `from`, and one frame later — while its body still stands — press `to`; read what the reader ends with.
      const leave = async (from, to) => {
        selectArtifact(view, "r-0");
        await held.settle();
        selectArtifact(view, from);
        await new Promise((next) => requestAnimationFrame(next));
        const standing = md?._landing ? md.childElementCount : null;
        selectArtifact(view, to);
        await held.settle();
        const end = whole(to);
        return {
          standing, total: whole(from).childElementCount, blocks: md?.childElementCount ?? null, want: end.childElementCount,
          same: md?.textContent === end.textContent, leftover: md?.textContent.includes(from) ?? null,
          reader: view?.querySelector(".artifacts-detail")?.dataset.artifactId ?? null,
        };
      };
      // r-long-1's text is held from check 2, so its body starts in the press; r-long-2's is not yet, so its answer comes
      // after the press and the body it leaves goes on standing until then. The second leaves a held text for a held one.
      return [await leave("r-long-1", "r-long-2"), await leave("r-long-2", "r-long-1")];
    });
    ok(
      "a press while a long body is still standing ends with the new report's whole render and nothing of the body it left",
      midway.every((one) => typeof one.standing === "number" && one.standing > 0 && one.standing < one.total
        && one.blocks === one.want && one.same === true && one.leftover === false),
      JSON.stringify(midway),
    );

    /* ---- 7. a press right after a scroll or an outline jump ------------------------------------------------------ */
    const rewound = await page.evaluate(async () => {
      const held = window.__PRESS__;
      const view = artifactsView();
      const drawer = view?.querySelector(".artifacts-drawer") ?? null;
      const reader = () => view?.querySelector(".artifacts-detail")?.dataset.artifactId ?? null;
      const seen = {};
      // Both long reports' texts are held by now, so a press stands the new body in its own microtasks: no frame stands
      // the reader empty in between, which would pull the scroll back to the top on its own.
      selectArtifact(view, "r-long-1");
      await held.settle();
      // The person scrolls the reader down and presses another card before the next frame.
      if (drawer) drawer.scrollTop = 1500;
      seen.scrolledTo = drawer?.scrollTop ?? null;
      held.card("r-long-2")?.click();
      await held.settle();
      seen.afterScroll = drawer?.scrollTop ?? null;
      seen.readerAfterScroll = reader();
      selectArtifact(view, "r-long-1");
      await held.settle();
      seen.topBeforeJump = drawer?.scrollTop ?? null;
      // The person jumps to a section in the outline and presses another card before the next frame.
      view?.querySelectorAll(".artifact-outline-list button")[12]?.click();
      seen.jumpedTo = drawer?.scrollTop ?? null;
      held.card("r-long-2")?.click();
      await held.settle();
      seen.afterJump = drawer?.scrollTop ?? null;
      seen.readerAfterJump = reader();
      return seen;
    });
    ok(
      "a press right after the person scrolled the reader stands the new card from its top",
      rewound.scrolledTo > 0 && rewound.readerAfterScroll === "r-long-2" && rewound.afterScroll === 0,
      JSON.stringify({ scrolledTo: rewound.scrolledTo, after: rewound.afterScroll, reader: rewound.readerAfterScroll }),
    );
    ok(
      "a press right after a jump in the outline stands the new card from its top",
      rewound.topBeforeJump === 0 && rewound.jumpedTo > 0 && rewound.readerAfterJump === "r-long-2" && rewound.afterJump === 0,
      JSON.stringify({ before: rewound.topBeforeJump, jumpedTo: rewound.jumpedTo, after: rewound.afterJump, reader: rewound.readerAfterJump }),
    );

    /* ---- 8. a report that stands whole stands its outline with it ------------------------------------------------- */
    const stood = await page.evaluate(async () => {
      const held = window.__PRESS__;
      const view = artifactsView();
      const first = Number.parseFloat(getComputedStyle(view).getPropertyValue("--artifact-reader-first-blocks"));
      const strip = view?.querySelector(".artifact-outline") ?? null;
      const shown = () => Boolean(strip) && !strip.hidden;
      const items = () => strip?.querySelectorAll(".artifact-outline-list button").length ?? null;
      const whole = document.createElement("div");
      paintMarkdown(whole, held.texts.get("r-middle").text);
      selectArtifact(view, "r-1");
      await held.settle();
      const read = await held.press(() => selectArtifact(view, "r-middle"));
      await held.settle();
      const middle = {
        first, read, total: whole.childElementCount, heads: whole.querySelectorAll(".md-head").length, end: shown(), endItems: items(),
      };
      const pairRead = await held.press(() => selectArtifact(view, "r-pair"));
      await held.settle();
      return { middle, pair: { reads: pairRead.reads, end: shown(), endItems: items() } };
    });
    ok(
      "a report that stands whole stands its outline in the press — the first frame already holds the strip with every heading — and reads no layout",
      stood.middle.total <= stood.middle.first && stood.middle.read.blocks === stood.middle.total
        && stood.middle.read.outline === true && stood.middle.read.outlineItems === stood.middle.heads && stood.middle.read.reads.length === 0
        && stood.middle.end === true && stood.middle.endItems === stood.middle.heads,
      JSON.stringify({
        first: stood.middle.first, blocks: stood.middle.read.blocks, total: stood.middle.total, atFirstFrame: stood.middle.read.outline,
        items: stood.middle.read.outlineItems, heads: stood.middle.heads, reads: stood.middle.read.reads, end: stood.middle.end, endItems: stood.middle.endItems,
      }),
    );
    ok(
      "a short report with two headings ends without an outline, and its press reads no layout",
      stood.pair.end === false && stood.pair.endItems === 0 && stood.pair.reads.length === 0,
      JSON.stringify(stood.pair),
    );
    ok("the press suite raised no page error", faults.length === 0, faults.slice(0, 3).join(" | "));
  } finally {
    await page.close();
  }
}
