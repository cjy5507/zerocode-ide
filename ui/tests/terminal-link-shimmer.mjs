import { runInBothEngines, startedAs } from "./both-engines.mjs";
import { readLines } from "./terminal-wide-glyphs.mjs";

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

  // The triangle can have its own glyph fit, and an OSC 8 target can cross
  // any number of ink boundaries. It is still one link, not one per span. A
  // step row of zo's compact turns is lit by a ground under all of it, never
  // underlined (shell.css, `zo-task://steps-`).
  const step = "zo-task://steps-0123456789abcdef";
  await page.evaluate(async (step) => {
    const term = await openTermTab({ placement: "tab" });
    setActiveTab(tabOfTerm(term).id);
    const draw = (tick) => window.__TERM_FEED__(term, {
      rows: [
        { index: 0, text: "  ▸ Ran 2 commands  other", runs: [
          [0, 2, { dim: true }], [2, 2, { link: 1, dim: true }], [4, 4, { link: 1 }],
          [8, 10, tick % 2 ? { link: 1, dim: true } : { link: 1 }], [20, 5, { link: 2 }],
        ] },
        { index: 1, text: `Working (${tick}s)`, runs: [] },
        { index: 2, text: "  ▸ Ran 1 command", runs: [
          [0, 2, { dim: true }], [2, 15, tick % 2 ? { dim: true, link: 3 } : { dim: true }],
        ] },
      ],
      links: tick === 0 ? [[1, step], [2, "zo-task://steps-other"], [3, "zo-task://steps-next"]] : [],
      size: [3, 72], cursor: [1, 0], cursor_visible: false, scrolled_lines: 0,
      full: tick === 0, alt_screen: false, view_offset: 0, scrollback_len: 0,
    });
    await draw(0);
    window.__TERM_LINK_SHIMMER__ = { row: termView(term).pre.querySelector(".term-row"), draw };
  }, step);
  const parts = page.locator(`.term-row .term-link[data-href="${step}"]`);
  await parts.last().hover();
  await page.waitForFunction(() => {
    const spans = [...window.__TERM_LINK_SHIMMER__.row.querySelectorAll(".term-link")];
    return spans.some((span) => span.matches(":hover")) &&
      spans.filter((span) => span.hasAttribute("data-link-hover")).length > 1 &&
      spans.every((span) => span.getAnimations().length === 0);
  });
  const seen = await page.evaluate(async (step) => {
    const { row, draw } = window.__TERM_LINK_SHIMMER__;
    const failed = [];
    const flashes = [];
    const counts = [];
    const CLEAR = "rgba(0, 0, 0, 0)";
    const ruled = (style) => style.textDecorationLine.includes("underline");
    for (let tick = 1; tick <= 8; tick += 1) {
      await draw(tick);
      await new Promise(requestAnimationFrame);
      const next = row.nextElementSibling.nextElementSibling.querySelector(".term-link");
      const nextStyle = next && getComputedStyle(next);
      if (tick % 2 && (!next || nextStyle.backgroundColor !== CLEAR || ruled(nextStyle))) {
        flashes.push([tick, nextStyle && [nextStyle.backgroundColor, nextStyle.textDecorationLine]]);
      }
      const spans = [...row.querySelectorAll(".term-link")];
      counts.push(spans.length);
      for (const span of spans) {
        const style = getComputedStyle(span);
        const lit = span.hasAttribute("data-link-hover") && style.backgroundColor !== CLEAR;
        if (!span.isConnected || ruled(style) || lit !== (span.dataset.href === step)) {
          failed.push([tick, span.textContent, lit, style.textDecorationLine]);
        }
      }
    }
    return { counts, failed, flashes };
  }, step);
  ok("the whole folded command link stays lit, with no underline, across ticks — not the adjacent link",
    new Set(seen.counts).size === 2 && !seen.failed.length, JSON.stringify(seen));
  ok("a reused span does not flash a ground or an underline when it becomes a link away from the pointer",
    seen.flashes.length === 0, JSON.stringify(seen.flashes));

  await testTerminalDecorations(page, ok);
}

// Sample the actual line under/through spaces, not the box of the scaled glyph.
// The middle space rides in a wide run; the ones on either side are Latin.
export async function testTerminalDecorations(page, ok) {
  const { cell, height, clips, linked, wide } = await page.evaluate(async () => {
    const term = await openTermTab({ placement: "tab" });
    setActiveTab(tabOfTerm(term).id);
    const view = termView(term);
    const text = "  ☑ v1.1.224 후\0보\0 통\0합\0 (build)";
    // The same step row in Korean: a blank rides inside the wide run, a narrow tail follows.
    const korean = "  ▸ 명\0령\0 완\0료\0 (3)";
    const rows = [
      { index: 0, text: "  ▸ Ran 1 command  ", runs: [[0, 2, { dim: true }], [2, 15, { dim: true, link: 1 }]] },
      ...[{ link: 2 }, { strike: true }, { underline: true, strike: true }].map((style, i) =>
        ({ index: i + 1, text, runs: [[2, text.length - 2, style]] })),
      { index: 4, text: korean, runs: [[2, korean.length - 2, { link: 3 }]] },
      // A run-list row (a task, not a step) is an ordinary link to the eye.
      { index: 5, text: "  ▸ Ran 1 command  ", runs: [[2, 15, { link: 4 }]] },
    ];
    await window.__TERM_FEED__(term, {
      rows, links: [
        [1, "zo-task://steps-0123456789abcdef"], [2, "https://example.test/build"],
        [3, "zo-task://steps-0123456789abcdef.2"], [4, "zo-task://task_6757a1b2_2"],
      ],
      size: [rows.length, 72], cursor: [0, 0], cursor_visible: false, scrolled_lines: 0,
      full: true, alt_screen: false, view_offset: 0, scrollback_len: 0,
    });
    document.body.classList.add("mod-held");
    const painted = [...view.pre.querySelectorAll(".term-row")];
    const cell = view.cell.width;
    return {
      cell, height: view.cell.height,
      clips: painted.map((row) => {
        const { x, y, height } = row.getBoundingClientRect();
        return { x, y, height, width: 32 * cell };
      }),
      linked: [...painted[0].querySelectorAll(".term-link")].map((span) => span.textContent).join(""),
      wide: painted.slice(1).map((row) => row.querySelector(".term-wide")?.textContent),
    };
  });
  try {
    // The pointer rests away from every row: a hover's ground is read below, not here.
    await page.mouse.move(0, 0);
    await page.waitForFunction(() => !document.querySelector("[data-link-hover]") &&
      [...document.querySelectorAll(".term-link")].every((span) =>
        getComputedStyle(span).textDecorationColor === getComputedStyle(span).color && span.getAnimations().length === 0));
    // ⌘ is held, so every other link is underlined: the step rows are still not, under
    // the triangle, the blank beside it, a blank inside a wide run, or past the row's end.
    const [indent, triangle, space, tail] = await readLines(page, clips[0], cell, [[0, 2], [2, 3], [3, 4], [17, 19]]);
    ok("the folded OSC 8 link starts at ▸, with no underline under it, the blank beside it or either margin",
      linked === "▸ Ran 1 command" && !indent && !tail && !space && triangle,
      JSON.stringify({ linked, indent, triangle, space, tail }));
    const [korTriangle, korBlank, korRiding, korAfter] = await readLines(page, clips[4], cell, [[2, 3], [3, 4], [8, 9], [13, 14]]);
    ok("a step row in Korean has no underline under its triangle, its wide run or the blank riding in it",
      korTriangle && !korBlank && !korRiding && !korAfter,
      JSON.stringify({ korTriangle, korBlank, korRiding, korAfter }));
    const [taskBlank] = await readLines(page, clips[5], cell, [[3, 4]]);
    ok("a task link of the run list keeps the underline a link earns", taskBlank !== null, JSON.stringify(taskBlank));
    for (const [i, name] of ["link", "strike", "underline and strike"].entries()) {
      const clip = clips[i + 1];
      const lines = await readLines(page, clip, cell, [[12, 13], [17, 18], [22, 23]]);
      ok(`the ${name} covers the same pixel rows across Latin and Korean`,
        wide[i] === "후보 통합" && Math.abs(clip.height - height) < 0.1 && lines.every((line) =>
          line && line.top === lines[0].top && line.bottom === lines[0].bottom),
        JSON.stringify({ wide: wide[i], height: clip.height, lines }));
    }

    // The pointer on the Korean step row lights all of it as one strip — narrow
    // runs, the wide run and the blank riding in it — and nothing beside it.
    await page.mouse.move(clips[4].x + 3.5 * cell, clips[4].y + clips[4].height / 2);
    await page.waitForFunction(() => {
      const spans = [...document.querySelectorAll('.term-link[data-href$=".2"]')];
      return spans.length > 1 && spans.every((span) => span.hasAttribute("data-link-hover") && span.getAnimations().length === 0);
    });
    const lit = await page.evaluate(() => [...document.querySelectorAll('.term-link[data-href$=".2"]')].map((span) => {
      const style = getComputedStyle(span);
      return {
        text: span.textContent, ground: style.backgroundColor, line: style.textDecorationLine,
        after: getComputedStyle(span, "::after").textDecorationLine,
      };
    }));
    // A tint is far under a stroke's contrast: ask for a sixth of it.
    const strip = await readLines(page, clips[4], cell, [[0, 2], [2, 3], [3, 4], [8, 9], [13, 14], [15, 16]], null, 16);
    const [margin, ...band] = strip;
    ok("the pointer on a step row lights every run of it as one even strip, with no underline",
      lit.every((run) => run.ground !== "rgba(0, 0, 0, 0)" && run.line === "none" && run.after === "none") &&
        !margin && band.every((line) => line && line.top === band[0].top && line.bottom === band[0].bottom),
      JSON.stringify({ lit, strip }));
  } finally {
    await page.mouse.move(0, 0);
    await page.evaluate(() => document.body.classList.remove("mod-held"));
  }
}

if (startedAs(import.meta.url)) await runInBothEngines([testTerminalLinkShimmer]);
