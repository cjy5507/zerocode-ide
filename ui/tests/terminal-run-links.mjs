import { openWindowTestPage } from "./window-boot.mjs";

/* zo's run list in this window (t-167212).
 *
 * zo draws each row of the run list under its prompt as an OSC 8 link to
 * `zo-task://` and the row's id. A click on the row asks the window to have
 * the zo that drew it open the row, over zo's own channel (`pane_open_run`):
 * for the pane that drew the link and no other, and said as the person's
 * click. Nothing is written into any pane — no key, no text — and nothing
 * opens here: no browser, no file, no other pane. When the window refuses (no
 * zo there, a zo that does not take the click, a worker's pane) nothing else
 * happens either. Any other address under that head stays text. */
export async function testTerminalRunLinks(browser, origin, ok) {
  const { page, faults } = await openWindowTestPage(browser, origin);
  try {
    const ID = "task_6757a1b2_2";
    const STEPS = ["▸ Ran 3 commands", "▸ Ran echo one", "… +2 more"];
    const STEP_IDS = ["steps-0123456789abcdef", "steps-0123456789abcdef.1", "steps-0123456789abcdef.more"];
    const shown = await page.evaluate(async ([ID, STEPS, STEP_IDS]) => {
      const cols = 64;
      const ROW = "$ shell background bash   3s · running";
      const wrong = {
        empty: "zo-task://", slash: "zo-task://task_1/2", bare: "zo-task:task_1", upper: "ZO-TASK://task_1",
        query: "zo-task://task_1?row=2", fragment: "zo-task://task_1#a", wide: "zo-task://１",
        spaced: "zo-task:// task_1", long: `zo-task://${"a".repeat(81)}`,
      };
      const labels = Object.keys(wrong);
      // The grid's row shape (grid.rs `WireRow`): the text once, `[at, len, style]` runs.
      const row = (index, parts) => {
        let text = "";
        const runs = [];
        for (const [piece, style] of parts) {
          if (style !== undefined) runs.push([text.length, piece.length, style]);
          text += piece;
        }
        return { index, text: text.padEnd(cols, " "), runs };
      };
      const draw = (term) => window.__TERM_FEED__(term, {
        scrolled_lines: 0, cursor: [0, 0], title: null, alt_screen: false,
        size: [8, cols], full: true, cursor_visible: true, mouse_tracking: "off",
        mouse_sgr: false, focus_reporting: false, bell: false, view_offset: 0, scrollback_len: 0,
        rows: [
          // zo's row: the link over all of it but its indent.
          row(0, [["  "], [ROW, { link: 1 }]]),
          // Every other shape under the head, each worn as a link would be.
          row(1, labels.flatMap((label, at) => [[" "], [label, { fg: { indexed: 6 }, underline: true, link: at + 2 }]])),
          // A compact turn's steps: the group, a call under it, the calls that did not fit.
          row(2, [["  "], [STEPS[0], { link: 20 }], ["  "], [STEPS[1], { link: 21 }], ["  "], [STEPS[2], { link: 22 }]]),
        ],
        links: [
          [1, `zo-task://${ID}`], ...labels.map((label, at) => [at + 2, wrong[label]]),
          ...STEP_IDS.map((id, at) => [20 + at, `zo-task://${id}`]),
        ],
      });
      const spans = (term) => [...termView(term).pre.querySelectorAll(".term-row span")];
      // By its words, or — a link in several runs — by where it points.
      const spanOf = (term, label) => spans(term).find((one) => one.textContent === label || one.dataset.href === label) ?? null;
      const until = async (ready, ms = 1000) => {
        const end = performance.now() + ms;
        while (!ready() && performance.now() < end) await new Promise((done) => setTimeout(done, 20));
      };

      // A view behind another keeps what it painted and paints nothing more
      // (`paint`), so the first tab's row is waited for before the second opens.
      const first = await openTermTab({ placement: "tab" });
      setActiveTab(tabOfTerm(first).id);
      await draw(first);
      await until(() => spanOf(first, ROW) !== null);
      const second = await openTermTab({ placement: "tab" });
      setActiveTab(tabOfTerm(second).id);
      await draw(second);
      await until(() => spanOf(second, ROW) !== null);

      const everyLink = spans(second).filter((one) => one.dataset.href !== undefined)
        .map((one) => [one.textContent, one.dataset.href]);
      const isStep = ([, href]) => href.startsWith("zo-task://steps-");
      const linked = everyLink.filter((one) => !isStep(one));
      // A link the glyph fit splits into runs is still one: its words joined, its address once.
      const stepLinks = [...new Set(everyLink.filter(isStep).map(([, href]) => href))]
        .map((href) => [everyLink.filter((one) => one[1] === href).map(([text]) => text).join(""), href]);
      const tip = spanOf(second, ROW)?.dataset.tip ?? null;
      const wrongSpans = labels.map((label) => [label, spanOf(second, label) !== null]);

      // What the clicks ask for, with the hand each call says made it.
      const seen = { opened: [], routed: [] };
      window.__RUN_LINKS__ = { seen, first, second, ROW, labels, spanOf, until };
      window.__ANSWER__.pane_open_run = (args, options) => {
        seen.opened.push({ term: args.term, run: args.run, hand: options?.headers?.["zerocode-hand"] ?? null });
        return null;
      };
      window.__RUN_LINKS__.heldRoute = routeHttpLink;
      routeHttpLink = (raw) => (seen.routed.push(raw), true);
      // Every call the clicks make, the window's clocks held out of the count.
      window.__HOLD_POLLERS__ = true;
      window.__RUN_LINKS__.before = { ...window.__COUNTS__ };
      termView(second).clearSelection();
      const at = spanOf(second, ROW)?.getBoundingClientRect() ?? null;
      const point = at === null ? null : { x: at.left + 2, y: at.top + at.height / 2 };
      return { first, second, ROW, linked, stepLinks, tip, wrongSpans, point };
    }, [ID, STEPS, STEP_IDS]);

    // The person's own click on the row in the tab in front: a trusted one.
    if (shown.point !== null) await page.mouse.click(shown.point.x, shown.point.y);

    const seen = await page.evaluate(async (STEP_IDS) => {
      const { seen, first, second, ROW, labels, spanOf, until } = window.__RUN_LINKS__;
      await until(() => seen.opened.length >= 1);
      const plain = seen.opened.splice(0);
      const click = async (term, label, extra = {}) => {
        // Independent activations, not a double click.
        await new Promise((done) => setTimeout(done, TERM_SELECT_MULTI_CLICK.windowMs + 20));
        termView(term).clearSelection();
        const span = spanOf(term, label);
        if (span === null) return;
        const at = span.getBoundingClientRect();
        const init = {
          clientX: at.left + 2, clientY: at.top + at.height / 2,
          bubbles: true, cancelable: true, ...extra,
        };
        span.dispatchEvent(new MouseEvent("mousedown", init));
        span.dispatchEvent(new MouseEvent("mouseup", init));
        span.dispatchEvent(new MouseEvent("click", init));
      };
      // ⌘+click on the row of the tab behind it: its own pane, not the one in front.
      await click(first, ROW, window.__TEST_PRIMARY_EVENT__);
      await until(() => seen.opened.length >= 1);
      const behind = seen.opened.splice(0);
      // The window refuses this one (no zo there, a zo that does not take
      // the click, a worker's pane): the page does nothing more.
      window.__FAIL__.add("pane_open_run");
      await click(second, ROW);
      await new Promise((done) => setTimeout(done, 200));
      window.__FAIL__.delete("pane_open_run");
      // A click on every other shape.
      for (const label of labels) await click(second, label);
      await new Promise((done) => setTimeout(done, 200));
      const wrongSent = seen.opened.splice(0);
      // A click on each link of the steps row asks for that link's own id.
      const stepped = [];
      for (const id of STEP_IDS) {
        await click(second, `zo-task://${id}`);
        await until(() => seen.opened.length >= 1);
        stepped.push(seen.opened.splice(0));
      }

      const after = { ...window.__COUNTS__ };
      const before = window.__RUN_LINKS__.before;
      window.__HOLD_POLLERS__ = false;
      window.__RELEASE_POLLERS__();
      routeHttpLink = window.__RUN_LINKS__.heldRoute;
      delete window.__ANSWER__.pane_open_run;
      delete window.__RUN_LINKS__;
      const calls = Object.fromEntries(Object.keys(after)
        .filter((name) => after[name] !== (before[name] ?? 0))
        .map((name) => [name, after[name] - (before[name] ?? 0)]));
      return { plain, behind, wrongSent, stepped, routed: seen.routed, calls };
    }, STEP_IDS);

    ok(
      "zo's run-list row is one link to zo-task://<its id> over its words, with no tip to read an address from",
      shown.linked.length >= 1 && shown.linked[0][0] === shown.ROW && shown.linked[0][1] === `zo-task://${ID}` &&
        shown.tip === null,
      JSON.stringify(shown),
    );
    ok(
      "no other address under zo-task is a link: none, a slash, no slashes, capitals, a query, a fragment, a wide digit, a space, 81 letters",
      shown.linked.length === 1 && shown.wrongSpans.every(([, painted]) => painted),
      JSON.stringify({ linked: shown.linked, wrongSpans: shown.wrongSpans }),
    );
    ok(
      "the person's click on the row asks the window, once, to have the zo in that pane open that row — said as the person's",
      JSON.stringify(seen.plain) === JSON.stringify([{ term: shown.second, run: ID, hand: "person" }]),
      JSON.stringify(seen.plain),
    );
    ok(
      "⌘+click on the row of a tab behind asks for that tab's own pane, not the one in front",
      seen.behind.length === 1 && seen.behind[0].term === shown.first && seen.behind[0].run === ID,
      JSON.stringify(seen.behind),
    );
    ok(
      "a click on any other shape asks nothing",
      seen.wrongSent.length === 0,
      JSON.stringify(seen.wrongSent),
    );
    ok(
      "the steps of a compact turn are links to their own ids — the group, a call under it, the calls that did not fit — with no tip",
      JSON.stringify(shown.stepLinks) === JSON.stringify(STEPS.map((text, at) => [text, `zo-task://${STEP_IDS[at]}`])),
      JSON.stringify(shown.stepLinks),
    );
    ok(
      "a click on each step asks the window, once, to have the zo in that pane open that step",
      JSON.stringify(seen.stepped.map((sent) => sent.map(({ term, run }) => [term, run]))) ===
        JSON.stringify(STEP_IDS.map((run) => [[shown.second, run]])),
      JSON.stringify(seen.stepped),
    );
    // The window's own three reads are left out of the count by name, and
    // nothing else is: `scm_status` and `upstream_status` read the checkout and
    // `list_dir` the folders the file tree shows. They write to no pane and open
    // nothing, and a window with no run link in it asks them too (t-167212).
    const OWN_READS = ["scm_status", "upstream_status", "list_dir"];
    const asked = Object.fromEntries(Object.entries(seen.calls).filter(([name]) => !OWN_READS.includes(name)));
    ok(
      "the clicks write 0 bytes to any pane and open nothing — no key, no input, no link route; no call but pane_open_run, the refused one too, and the window's own reads",
      seen.routed.length === 0 && JSON.stringify(asked) === JSON.stringify({ pane_open_run: 6 }),
      JSON.stringify({ routed: seen.routed, calls: seen.calls }),
    );
    ok("the run-list link checks raised no errors", faults.length === 0, faults.join(" | "));
  } finally {
    await page.close();
  }
}
