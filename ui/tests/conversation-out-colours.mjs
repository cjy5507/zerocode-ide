/* What a step printed, in colour when it is a file's lines (2026-12-23, the person: 「한색으로만 나와서」).
 *
 *   1. A read's output, a shell step's that reads files of one language, a search's `path:12:` lines and a diff's wear
 *      the colours of an answer's fences. A line number is never part of the code, and a comment that runs over
 *      lines is followed past it; a search's lines are read one by one, so what one opens the next does not wear.
 *   2. What a program printed, files of several languages and a failed step keep their one ink.
 *   3. The words are the ones printed: the copy, the doors to a file's line, the two ends of a long output and the
 *      line between them stand as they did, folded and opened.
 *   4. A find's mark stays on its words when their colours come after it, and a selection keeps its nodes.
 *   5. Every role reads 4.5:1 or more on the output's ground, in both themes.
 *
 * Synthetic conversations only.
 *
 *   WINDOW_SUITES='^conversation-out-colours$' node ui/tests/window.mjs
 *   node ui/tests/conversation-out-colours.mjs [--engine webkit] */
import { pathToFileURL } from "node:url";
import { resolve } from "node:path";
import { chromium, createWindowServer, openWindowTestPage } from "./window-boot.mjs";
import { openConversation } from "./conversation-parity.mjs";
import { PROBE } from "./conversation-diff-colours.mjs";
import { webkitType } from "./conversation-perf.mjs";

const OUT_ROLES = ["keyword", "string", "number", "comment", "function", "type", "constant", "operator", "tag", "attribute", "meta", "link", "invalid", "inserted", "deleted"];

const numbered = (lines, from, lead = (at) => String(at)) => lines.map((line, at) => `${lead(from + at)}\t${line}`).join("\n");

/* Sixteen lines: more than an output's two ends show. The comment runs over lines 98 to 101, where the numbers grow
 * by a digit. */
const BASKET_CS = [
  "public class Basket", "{", "    /* The basket's own count,", "     * kept by hand:", "     * 3 of them.", "     */",
  "    private int total = 3;", "    public string Title => \"basket\";", "",
  "    public bool Any()", "    {", "        return total > 0; // some", "    }", "",
  "    public string Tail = \"end\";", "}",
];

const steps = (id, name, kind, input, output, extra = {}, error = false) => [
  { role: "tool", text: `${name} · ${input}`, tool: { call_id: id, name, kind, input, is_error: false, ...extra } },
  { role: "tool_result", text: output, tool: { call_id: id, is_error: error } },
  { role: "assistant", text: `${id} 끝.` },
];
const shell = (id, command, output, error = false) => steps(id, "Bash", "bash", command, output, {}, error);

const LONG_TS = Array.from({ length: 420 }, (_, at) => `const row${at} = "a${at}"; // ${at}`).join("\n").slice(0, 16 * 1024);

/* Each step: what it printed, and the words in it that wear a role (every character of them) or, with "", none. */
const SCENES = [
  { id: "read", turns: (text) => steps("read", "Read", "read", "{}", text, { file: { path: "src/Basket.cs" } }), text: numbered(BASKET_CS, 96),
    wears: [["public class", "keyword"], ["\"end\"", "string"], ["96\t", ""], ["110\t", ""]],
    whole: [["The basket's own count,", "comment"], ["kept by hand:", "comment"], ["3 of them.", "comment"], ["99\t", ""], ["100\t", ""], ["private", "keyword"], ["// some", "comment"]] },
  { id: "sed", turns: (text) => shell("sed", "cd /Users/dev/shop && sed -n '1,4p' src/basket.rs", text),
    text: "pub fn count() -> u32 {\n    let label = \"three\"; // three\n    3\n}", wears: [["pub fn", "keyword"], ["\"three\"", "string"], ["// three", "comment"]] },
  { id: "nl", turns: (text) => shell("nl", "nl -ba tools/basket.py | sed -n '9,11p'", text),
    text: numbered(["def count():", "    \"\"\"Three", "    of them.\"\"\""], 9, (at) => String(at).padStart(6)), wears: [["def", "keyword"], ["of them.", "string"], ["11\t", ""]] },
  { id: "grep", turns: (text) => shell("grep", "grep -n -A 2 'basket.rs' src/shop.ts | head -20", text),
    text: "4:/** Opens here\n9:const total = 3;", wears: [["/** Opens here", "comment"], ["const", "keyword"], ["9:", ""]] },
  { id: "hits", turns: (text) => shell("hits", "rg -n total src", text),
    text: "src/basket.rs:3:    let total = 1;\nsrc/basket.py:7:def total():\nnotes.zzz:1:let total", wears: [["let", "keyword"], ["def", "keyword"], ["src/basket.py:7", ""]], doors: 3 },
  { id: "diff", turns: (text) => shell("diff", "git diff -- src/basket.rs", text),
    text: "--- a/src/basket.rs\n+++ b/src/basket.rs\n@@ -1,2 +1,2 @@\n-let old = 1;\n+let new = 2;\n same", wears: [["-let old = 1;", "deleted"], ["+let new = 2;", "inserted"]] },
  { id: "zo", turns: (text) => shell("zo", "sed -n 1,2p src/basket.rs", text),
    text: "[zo] `sed -n 1,2p src/basket.rs` ran as Read — it's one read.\nlet total = 3;\nlet label = 'a';", wears: [["let", "keyword"], ["[zo] `sed -n 1,2p src/basket.rs` ran as Read — it's one read.", ""]] },
  { id: "php", turns: (text) => shell("php", "sed -n 10,11p src/Basket.php", text),
    text: "return $this->total; // a piece\n$label = 'a';", wears: [["return", "keyword"], ["// a piece", "comment"], ["'a'", "string"]] },
  { id: "page", turns: (text) => shell("page", "head -2 src/page.php", text),
    text: "<p>return 'a'</p>\n<?php return 'b';", wears: [["return 'a'", ""], ["'b'", "string"]] },
  { id: "ran", turns: (text) => shell("ran", "cargo test -p shop", text), text: "let total = 3; // running\nfn main() {}", wears: null },
  { id: "several", turns: (text) => shell("several", "cat src/basket.rs src/basket.py", text), text: "let total = 3;\ndef total():", wears: null },
  { id: "failed", turns: (text) => shell("failed", "cat src/basket.rs", text, true), text: "let total = 3; // no such file", wears: null },
  { id: "long", turns: (text) => shell("long", "cat src/long.ts", text), text: LONG_TS, wears: [["const", "keyword"], ["\"a0\"", "string"]] },
];

/* What a command prints as code: the files whose lines it holds and whether each stands alone, or null. */
const COMMANDS = [
  ["cat a.rs", ["a.rs"], false], ["sed -n '1,80p' src/a.rs", ["1,80p", "src/a.rs"], false],
  ["cd /Users/dev/shop && LC_ALL=C cat \"src/my a.rs\" 2>/dev/null | head -20", ["src/my a.rs"], false],
  ["echo '== a'; /usr/bin/sed -n 1,3p a.ts; wc -l a.ts", ["1,3p", "a.ts"], false],
  ["git show HEAD~1:src/a.go | nl -ba", ["src/a.go"], false],
  ["grep -n 'b.py' a.rs", ["a.rs"], true], ["rg -n -A 3 total src | head -40", ["src"], true], ["git grep -n total", null],
  ["cat a.rs > b.ts", ["a.rs"], false],
  ["git diff -- a.rs", null], ["git show HEAD", null], ["cargo test", null], ["python3 a.py", null], ["cat a.json | jq .", null],
  ["cat > a.rs <<'EOF'\nlet a = 1;\nEOF", null], ["for f in a.rs; do cat $f; done", null], ["ls src/a.rs", null], ["cat $(ls a.rs) | xargs rm", null], ["", null],
];

export async function testConversationOutColours(browser, origin, ok) {
  const { page, faults } = await openWindowTestPage(browser, origin);
  try {
    await openConversation(page, [{ role: "user", text: "읽어 줘" }, ...SCENES.flatMap((scene) => scene.turns(scene.text))]);
    await page.evaluate(PROBE);
    const seen = await page.evaluate(async ({ scenes, commands, wanted }) => {
      const { ground, ratio, channels, settle, frames, rolesOf, theme } = window.__DIFFS__;
      const seen = {};
      const list = document.querySelector("#worker-view .helper-turns");
      const rows = [...list.querySelectorAll(":scope > .helper-turn.is-tool")];
      const partsOf = (at) => {
        const words = rows[at].querySelector(".helper-tool-output");
        return { words, content: words.querySelector(".helper-tool-text"), gap: words.querySelector(".helper-tool-gap") };
      };
      const spansIn = (at) => partsOf(at).content.querySelectorAll("[class^='out-code-']").length;
      const at = (id) => scenes.findIndex((scene) => scene.id === id);
      // The editor, opened first, brings its table alone: what reads code with it comes for the first output.
      seen.loaded = [typeof window.CM6, typeof stepCodeJob];
      await ensureVendorCm6();
      seen.loaded.push(typeof window.CM6, typeof stepCodeJob);
      // Each step opened as a person opens it, and what stands before the colours come.
      for (const row of rows) row.querySelector("summary").click();
      await frames(1);
      const gapBefore = partsOf(at("read")).gap;
      gapBefore?.focus();
      await settle();
      const wrongIn = (content, wears) => {
        const text = content.textContent;
        const roles = rolesOf(content);
        return wears.filter(([words, role]) => {
          const from = text.indexOf(words);
          return from < 0 || roles.slice(from, from + words.length).some((one, place) => one !== role && words[place].trim() !== "");
        }).map(([words, role]) => `${words}≠${role || "plain"}`);
      };
      seen.steps = scenes.map((scene, place) => {
        const { words, content, gap } = partsOf(place);
        const lines = scene.text.split("\n");
        const ends = gap ? [...lines.slice(0, 3).join("\n"), gap.textContent, ...lines.slice(-3).join("\n")].join("") : scene.text;
        return {
          id: scene.id, spans: spansIn(place), wrong: scene.wears ? wrongIn(content, scene.wears) : [],
          words: content.textContent === ends && words.__said === scene.text, doors: content.querySelectorAll(".helper-out-path").length,
        };
      });
      seen.gap = { same: partsOf(at("read")).gap === gapBefore, focused: document.activeElement === gapBefore, text: gapBefore?.textContent ?? "" };

      // The whole of it opened, folded, and opened again: coloured each time, the words the ones printed.
      const whole = scenes[at("read")];
      partsOf(at("read")).gap.click();
      await settle();
      seen.whole = { wrong: wrongIn(partsOf(at("read")).content, [...whole.wears, ...whole.whole]), words: partsOf(at("read")).content.textContent === whole.text };
      rows[at("read")].querySelector(".helper-tool-well:not([hidden]) > .helper-expand").click();
      const folded = partsOf(at("read"));
      seen.folded = { wrong: wrongIn(folded.content, whole.wears), gap: folded.gap !== null };
      rows[at("read")].querySelector(".helper-tool-output").parentElement.querySelector(".helper-code-copy").click();
      await window.__PAINTED__();
      seen.copied = window.__CLIPBOARD_WRITES__.at(-1) === whole.text;
      await settle();

      seen.commands = commands.map(([command, files, alone]) => {
        const said = JSON.stringify(typeof shellCodeOf === "function" ? shellCodeOf(command) : "no reader");
        return said === JSON.stringify(files === null ? null : { files, alone }) ? null : `${command} → ${said}`;
      }).filter(Boolean);

      // A selection inside an output keeps its nodes until it moves; its colours come then.
      const held = partsOf(at("sed"));
      held.words.__said = null;
      dressToolOut(held.words, held.content, `${scenes[at("sed")].text}\n// again`, () => ({ files: ["src/basket.rs"], alone: false }));
      const selection = document.getSelection();
      selection.setBaseAndExtent(held.content.firstChild, 0, held.content.firstChild, 6);
      const anchor = selection.anchorNode;
      await frames(20);
      seen.selection = { kept: anchor.isConnected && selection.toString() === "pub fn", spans: spansIn(at("sed")) };
      selection.removeAllRanges();
      await settle();
      seen.selection.after = spansIn(at("sed"));

      // An output that grows while its first words are still being read, and hold no colour: the newer ones take theirs.
      const growing = partsOf(at("sed"));
      const grow = (text) => dressToolOut(growing.words, growing.content, text, () => ({ files: ["src/basket.rs"], alone: false }));
      grow("total");
      codeColour.job = nextCodeJob();
      grow("total\nlet more = 1;");
      await settle();
      seen.grown = spansIn(at("sed"));

      // A page set aside while an output waits: it goes on where it stopped when the page returns.
      const parked = partsOf(at("sed"));
      dressToolOut(parked.words, parked.content, `${scenes[at("sed")].text}\n// parked`, () => ({ files: ["src/basket.rs"], alone: false }));
      const place = list.nextSibling;
      const holder = list.parentElement;
      list.remove();
      await frames(20);
      seen.parked = { away: spansIn(at("sed")) };
      holder.insertBefore(list, place);
      colourCodeAgainIn(list);
      await settle();
      seen.parked.back = spansIn(at("sed"));

      // Contrast: every role on the output's own ground, and the plain words'.
      const probe = document.createElement("span");
      partsOf(at("read")).content.append(probe);
      seen.contrast = {};
      for (const name of ["dark", "light"]) {
        await theme(name);
        await frames(2);
        seen.contrast[name] = {};
        for (const role of ["", ...wanted]) {
          probe.className = role === "" ? "" : `out-code-${role}`;
          seen.contrast[name][role || "words"] = ratio(channels(getComputedStyle(probe).color), ground(probe));
        }
      }
      probe.remove();
      document.documentElement.removeAttribute("data-theme");
      const rolesRamp = [...new Set(editorHighlightStyle().specs.map((spec) => /^var\(--syntax-([a-z]+)\)$/.exec(spec.color ?? "")?.[1]).filter(Boolean))].filter((role) => !CODE_PLAIN_ROLES.has(role));
      seen.unruled = rolesRamp.filter((role) => !wanted.includes(role));
      return seen;
    }, { scenes: SCENES.map(({ turns, ...scene }) => scene), commands: COMMANDS, wanted: OUT_ROLES });

    const coloured = seen.steps.filter((one, at) => SCENES[at].wears);
    const plain = seen.steps.filter((one, at) => !SCENES[at].wears);
    ok("an output that is a file's lines wears the fences' colours — a read's, a shell read's, a search's one line at a time, a hit's in its own file's language, a diff's — and never the numbers before the lines",
      coloured.every((one) => one.spans > 0 && one.wrong.length === 0), JSON.stringify(coloured.map(({ id, spans, wrong }) => ({ id, spans, wrong }))));
    ok("a page that shows no code has loaded neither the editor's table nor what reads code with it, and an editor opened first leaves the second to the first output",
      seen.loaded.join() === "undefined,undefined,object,undefined", seen.loaded.join());
    ok("what a program printed, files of several languages and a failed step keep their one ink",
      plain.length === 3 && plain.every((one) => one.spans === 0), JSON.stringify(plain));
    ok("the words are the ones printed, with every door to a file's line where it stood",
      seen.steps.every((one, at) => one.words && one.doors === (SCENES[at].doors ?? 0)), JSON.stringify(seen.steps.map(({ id, words, doors }) => ({ id, words, doors }))));
    ok("the line between a long output's two ends is the same button, the keyboard still on it, when the colours come",
      seen.gap.same && seen.gap.focused && seen.gap.text.includes("10"), JSON.stringify(seen.gap));
    ok("opened whole, a comment that runs over lines is followed past the numbers between them; folded again the two ends wear their colours at once, and the copy takes the whole as printed",
      seen.whole.words && seen.whole.wrong.length === 0 && seen.folded.gap && seen.folded.wrong.length === 0 && seen.copied, JSON.stringify({ whole: seen.whole, folded: seen.folded, copied: seen.copied }));
    ok("a command is read as code only when it prints files' lines and runs nothing else", seen.commands.length === 0, seen.commands.join("\n"));
    ok("a selection in an output keeps its nodes, and the colours come once it has moved", seen.selection.kept && seen.selection.spans === 0 && seen.selection.after > 0, JSON.stringify(seen.selection));
    ok("an output that grows takes the colours of its newest words", seen.grown > 0, String(seen.grown));
    ok("an output left waiting on a page set aside takes its colours when the page returns", seen.parked.away === 0 && seen.parked.back > 0, JSON.stringify(seen.parked));
    const low = Object.entries(seen.contrast).flatMap(([name, all]) => Object.entries(all).filter(([, at]) => at < 4.5).map(([role, at]) => `${name} ${role} ${at}`));
    ok("every role the ramp colours reads 4.5:1 or more on an output's ground, in the dark theme and the light one", low.length === 0 && seen.unruled.length === 0, JSON.stringify({ low, unruled: seen.unruled, contrast: seen.contrast }));

    // A find opens a line the two ends held back, before that output has any colour: the mark stays on its words.
    const found = await page.evaluate(async (at) => {
      const { settle } = window.__DIFFS__;
      const words = document.querySelectorAll("#worker-view .helper-turns > .helper-turn.is-tool")[at].querySelector(".helper-tool-output");
      openFind();
      await window.__PAINTED__();
      const field = document.querySelector("#worker-view .chat-find .file-find-field");
      // The output as it is first opened: its words stand, and nothing is remembered of their colours.
      codeColour.kept.clear();
      codeColour.keptChars = 0;
      const text = `${words.__said} `;
      dressToolOut(words, words.querySelector(".helper-tool-text"), text, words.__code);
      field.value = "row200 =";
      field.dispatchEvent(new Event("input", { bubbles: true }));
      const marked = () => [...(CSS.highlights.get("chat-find-active-match") ?? [])].map((range) => range.toString()).join("|");
      const first = { marked: marked(), spans: words.querySelectorAll("[class^='out-code-']").length };
      await settle();
      const after = { marked: marked(), spans: words.querySelectorAll("[class^='out-code-']").length, open: words.classList.contains("is-open") };
      document.querySelector("#worker-view .chat-find .file-find-close").click();
      return { first, after, left: CSS.highlights.has("chat-find-active-match") };
    }, SCENES.findIndex((scene) => scene.id === "long"));
    ok("a find's mark stays on its words when their colours come after it, and goes with the find",
      found.first.marked === "row200 =" && found.after.marked === "row200 =" && found.after.open && found.first.spans === 0 && found.after.spans > 1000 && !found.left, JSON.stringify(found));
    ok("the page raised no errors", faults.length === 0, faults.join("\n"));
  } finally {
    await page.close();
  }
}

if (import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const engine = process.argv.includes("webkit") ? "webkit" : "chromium";
  const { files, origin } = await createWindowServer();
  const browser = await (engine === "webkit" ? webkitType() : chromium).launch({ headless: true });
  let failed = 0;
  try {
    await testConversationOutColours(browser, origin, (said, pass, details = "") => {
      const told = !pass || process.env.PARITY_DETAILS === "1";
      console.log(`${pass ? "PASS" : "FAIL"} ${said}${told ? `\n  ${details}` : ""}`);
      if (!pass) failed += 1;
    });
  } finally {
    await browser.close();
    files.close();
  }
  if (failed) process.exitCode = 1;
}
