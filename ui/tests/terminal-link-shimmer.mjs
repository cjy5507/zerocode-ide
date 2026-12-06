import { runInBothEngines, startedAs } from "./both-engines.mjs";

export async function testTerminalLinkShimmer(page, ok) {
  const href = "https://example.test/status";
  await page.evaluate(async (href) => {
    const term = await openTermTab({ placement: "tab" });
    setActiveTab(tabOfTerm(term).id);
    const { pre } = termView(term);
    const cols = 72;

    // Keep the link at the same column while the style boundaries and clock change.
    const feed = async (count, tick) => {
      let text = "";
      const runs = [];
      const expected = [];
      const add = (piece, cls = "", style) => {
        if (style) runs.push([text.length, piece.length, style]);
        text += piece;
        expected.push([piece, `${cls ? `${cls} ` : ""}term-fg-default`]);
      };
      add("* ", "bold", { bold: true });
      const word = "Working!";
      let at = 0;
      for (let i = 0; i < count; i += 1) {
        const len = i === 0 ? word.length - count + 1 : 1;
        const cls = (i + tick) % 2 === 0 ? "dim" : "italic";
        add(word.slice(at, at + len), cls, { [cls]: true });
        at += len;
      }
      add(" (");
      add(`3m ${40 + tick}s`, "underline", { underline: true });
      add(") - last: ");
      add(href, "term-link");
      add(" ".repeat(cols - text.length));

      await window.__TERM_FEED__(term, {
        rows: [{ index: 0, text, runs }], scrolled_lines: 0, cursor: [1, 0], title: null,
        alt_screen: false, size: [2, cols], full: tick === 0, cursor_visible: false,
        mouse_tracking: "off", mouse_sgr: false, bell: false, view_offset: 0, scrollback_len: 0,
      });
      return expected;
    };
    await feed(5, 0);
    window.__TERM_LINK_SHIMMER__ = { row: pre.querySelector(".term-row"), feed };
  }, href);

  const link = page.locator(`.term-row .term-link[data-href="${href}"]`);
  await link.hover();
  await page.waitForFunction(() => {
    const span = window.__TERM_LINK_SHIMMER__.row.querySelector(".term-link");
    const style = getComputedStyle(span);
    return span.matches(":hover") && style.textDecorationLine === "underline" &&
      style.textDecorationColor === style.color && !tipNode.hidden && tipNode.textContent === span.dataset.tip;
  });

  const frames = await page.evaluate(async (href) => {
    const { row, feed } = window.__TERM_LINK_SHIMMER__;
    const span = row.querySelector(".term-link");
    const { tip } = span.dataset;
    const color = getComputedStyle(span).textDecorationColor;
    const kept = [row.firstChild, ...Array.from(row.childNodes).slice(-3)];
    let mutations = 0;
    const countKeptMutations = (records) => {
      for (const record of records) {
        if (kept.some((node) => node.contains(record.target) ||
          [...record.addedNodes, ...record.removedNodes].includes(node))) mutations += 1;
      }
    };
    const observer = new MutationObserver(countKeptMutations);
    observer.observe(row, { subtree: true, childList: true, attributes: true, characterData: true });
    const seen = [];
    try {
      // The repeated count checks an equal-length update as well as growth and shrinkage.
      for (const count of [7, 4, 8, 5, 5, 7, 4, 8, 5, 7, 4, 8]) {
        await new Promise((resolve) => setTimeout(resolve, 32));
        const expected = await feed(count, seen.length + 1);
        countKeptMutations(observer.takeRecords());
        const actual = Array.from(row.childNodes, (node) => [node.textContent, node.className]);
        const current = row.querySelector(".term-link");
        seen.push({
          count,
          rowMatches: JSON.stringify(actual) === JSON.stringify(expected),
          sameNodes: current === span && kept[0] === row.firstChild &&
            kept.slice(1).every((node, i) => node === row.childNodes[row.childNodes.length - 3 + i]),
          sameLink: current?.textContent === href && current.dataset.href === href &&
            tip.includes(href) && current.dataset.tip === tip && current.classList.contains("term-link"),
          mutations,
          hovered: current?.matches(":hover") ?? false,
          underlined: !!current && getComputedStyle(current).textDecorationColor === color,
          tooltip: !tipNode.hidden && tipNode.textContent === tip,
        });
      }
    } finally {
      observer.disconnect();
    }
    return seen;
  }, href);

  const check = (label, pass) => {
    const failed = frames.find((frame) => !pass(frame));
    ok(label, failed === undefined, JSON.stringify({ frames: frames.length, firstFailure: failed }));
  };
  check("the status row has the exact text and classes after its run count grows, shrinks, or stays the same",
    (frame) => frame.rowMatches);
  check("the unchanged row spans keep their identity and link data without DOM mutations",
    (frame) => frame.sameNodes && frame.sameLink && frame.mutations === 0);
  check("the link stays hovered, underlined, and described by its tooltip while output shimmers",
    (frame) => frame.hovered && frame.underlined && frame.tooltip);
}

if (startedAs(import.meta.url)) await runInBothEngines([testTerminalLinkShimmer]);
