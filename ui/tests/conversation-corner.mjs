import { openWindowTestPage } from "./window-boot.mjs";
import { afterTurns } from "./conversation-after.mjs";
import { openPaneConversation, standZo } from "./conversation-parity.mjs";

/* The pane's own actions stand in the conversation's head row, never over its controls (2026-12-22, window artifact
 * p-bd96c1f016579448). */
export async function testConversationCorner(browser, origin, ok) {
  const { page, faults } = await openWindowTestPage(browser, origin);
  try {
    await standZo(page);
    await openPaneConversation(page, afterTurns);
    const read = () => page.evaluate(() => {
      const slot = document.querySelector(".pane-slot:has(> .pane-chat:not([hidden]))");
      const box = (node) => { const b = node.getBoundingClientRect(); return { left: b.left, right: b.right, top: b.top, bottom: b.bottom, mid: Math.round(b.top + b.height / 2), h: b.height }; };
      const shown = (node) => node.checkVisibility();
      const acts = [...slot.querySelectorAll(":scope > .pane-title-bar .pane-title-act")].filter(shown);
      const head = [...slot.querySelectorAll(".chat-head button")].filter(shown);
      const find = slot.querySelector(".chat-head-find");
      const over = (a, b) => a.left < b.right - 0.5 && b.left < a.right - 0.5 && a.top < b.bottom - 0.5 && b.top < a.bottom - 0.5;
      return {
        width: Math.round(slot.getBoundingClientRect().width),
        acts: acts.length,
        covered: acts.flatMap((act) => head.filter((one) => over(box(act), box(one))).map((one) => one.className)),
        lost: [...acts, ...head].filter((one) => { const b = box(one); return document.elementFromPoint((b.left + b.right) / 2, (b.top + b.bottom) / 2)?.closest("button") !== one; }).map((one) => one.className),
        mids: [...new Set([...acts, find].map((one) => box(one).mid))],
        inside: acts.every((one) => box(one).right <= slot.getBoundingClientRect().right),
        small: Math.min(...acts.map((one) => box(one).h)),
      };
    });
    for (const width of [1440, 900, 640, 390, 320]) {
      await page.setViewportSize({ width, height: 900 });
      await page.evaluate(async () => { for (let beat = 0; beat < 3; beat += 1) await new Promise((done) => requestAnimationFrame(done)); });
      const seen = await read();
      ok(`At ${width}px the pane's actions stand beside the head's own controls, on their line, each pressable`,
        seen.acts > 0 && seen.covered.length === 0 && seen.lost.length === 0 && seen.inside && seen.small >= 28 && Math.max(...seen.mids) - Math.min(...seen.mids) <= 1, JSON.stringify(seen));
    }
    // The longest words of the four catalogs, in the narrowest pane.
    for (const locale of ["en", "es", "ko"]) {
      const met = await page.evaluate(async (locale) => {
        await setLocale(locale, { refresh: false, persist: false });
        paintPaneChat(activeTerm());
        for (let beat = 0; beat < 3; beat += 1) await new Promise((done) => requestAnimationFrame(done));
        const slot = document.querySelector(".pane-slot:has(> .pane-chat:not([hidden]))");
        const all = [...slot.querySelectorAll(".chat-head :is(button, summary), :scope > .pane-title-bar .pane-title-act")].filter((node) => node.checkVisibility()).map((node) => [node.className, node.getBoundingClientRect()]);
        return all.flatMap(([one, a], at) => all.slice(at + 1).filter(([, b]) => a.left < b.right - 0.5 && b.left < a.right - 0.5 && a.top < b.bottom - 0.5 && b.top < a.bottom - 0.5).map(([other]) => `${one} × ${other}`));
      }, locale);
      ok(`At 320px no control of the head lies on another (${locale})`, met.length === 0, met.join(", "));
    }
    // A conversation that changed no file has no review button; the search still leaves the actions their room.
    const places = await page.evaluate(() => {
      const [find, review] = [".chat-head-find", ".chat-head-review"].map((css) => document.querySelector(`.pane-chat ${css}`));
      const at = () => Math.round(find.getBoundingClientRect().right);
      const seen = [at()];
      review.style.display = "none";
      seen.push(at());
      review.style.display = "";
      return seen;
    });
    ok("Without the review button the search stands where it stood", places[0] === places[1], places.join());
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.evaluate(async () => { await splitActivePane("vertical"); await window.__PAINTED__(); });
    const split = await read();
    ok("In a split pane the close joins them and still covers nothing", split.acts >= 2 && split.covered.length === 0 && split.lost.length === 0, JSON.stringify(split));
    // A `:has()` whose subject or ancestor is the slot is asked again by every frame of the terminal in it.
    const asked = await page.evaluate(() => {
      const found = [];
      const walk = (rules) => { for (const rule of rules) { if (/\.pane-slot(?:[.:[][^ >~+]*)?:has\(/.test(rule.selectorText ?? "")) found.push(rule.selectorText); if (rule.cssRules) walk(rule.cssRules); } };
      for (const sheet of document.styleSheets) walk(sheet.cssRules);
      return found;
    });
    ok("No rule asks a pane's slot what it holds", asked.length === 0, asked.join("\n"));
    ok("The page made no fault", faults.length === 0, faults.join("\n"));
  } finally {
    await page.close();
  }
}

/* What the person said stands up to six lines where the pane is wide enough, and a message cut in a narrow pane is whole
 * once the pane has the room (2026-12-22). */
export async function testConversationClipWidth(browser, origin, ok) {
  const { page, faults } = await openWindowTestPage(browser, origin);
  try {
    await page.setViewportSize({ width: 390, height: 900 });
    await standZo(page);
    await openPaneConversation(page, [
      { role: "user", text: Array.from({ length: 5 }, (_, at) => `${at + 1}. 목록의 폭을 맞춰줘`).join("\n") },
      { role: "assistant", text: "맞췄습니다." },
      { role: "user", text: Array.from({ length: 12 }, (_, at) => `${at + 1}. 긴 부탁`).join("\n") },
      { role: "assistant", text: "끝났습니다." },
    ]);
    const read = async () => {
      await page.evaluate(async () => { for (let beat = 0; beat < 4; beat += 1) await new Promise((done) => requestAnimationFrame(done)); });
      return page.evaluate(() => [...document.querySelectorAll(".pane-chat .helper-turn.is-user")].map((row) => {
        const said = row.querySelector(".helper-said");
        return { cut: said.classList.contains("is-clipped"), door: Boolean(row.querySelector(".helper-expand")), hidden: said.scrollHeight - said.clientHeight };
      }));
    };
    const narrow = await read();
    await page.setViewportSize({ width: 1440, height: 900 });
    const wide = await read();
    ok("A narrow pane cuts five lines, and the same message is whole with no door once the pane is wide", narrow[0].cut && narrow[0].door && !wide[0].cut && !wide[0].door && wide[0].hidden <= 1, JSON.stringify({ narrow, wide }));
    ok("Twelve lines stay cut with their door in both", narrow[1].cut && wide[1].cut && wide[1].door && wide[1].hidden > 50, JSON.stringify(wide));
    ok("The page made no fault", faults.length === 0, faults.join("\n"));
  } finally {
    await page.close();
  }
}
