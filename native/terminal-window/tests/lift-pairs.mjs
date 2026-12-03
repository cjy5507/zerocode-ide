#!/usr/bin/env node
/* The page's own legibility lift, run as it is, over a sample of colour pairs:
 * what `tests/lift_pairs.rs` holds the window's port (src/legibility.rs) to.
 *
 *   node native/terminal-window/tests/lift-pairs.mjs > native/terminal-window/tests/fixtures/lift-pairs.json
 *
 * Nothing is copied by hand: the functions (`cssColor` through
 * `finiteColorClass`), the values they share, and the lines of `runsOf` that
 * settle a run's ink (reverse, bold, then the lift) are cut out of
 * ui/shell-term.js by name and run. The page reads its tokens from the
 * document's root, so the stand-in root holds what tokens.css puts there —
 * the 256 palette tokens and `--term-screen-bg` — from the theme fixture;
 * `--term-fg` and `--term-bg-solid` are set on `.term`, not the root, and read
 * as empty, as they do in the page. */
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const SOURCE = readFileSync(join(here, "../../../ui/shell-term.js"), "utf8");
const THEME = JSON.parse(readFileSync(join(here, "fixtures/dom-theme.json"), "utf8"));

const FUNCTIONS = [
  "cssColor",
  "termMinContrast",
  "resolveToken",
  "readColor",
  "luminance",
  "contrastRatio",
  "readableOn",
  "computeReadable",
  "nearestReadableIndex",
  "finiteColorClass",
];
const VALUES = [
  "termContrastBar",
  "paletteGeneration",
  "contrastLift",
  "indexedContrastLift",
  "resolvedTokens",
  "TERM_PALETTE_SIZE",
  "TERM_GROUND_TOKEN",
  "TERM_SCREEN_GROUND",
];

/* A top-level function, from `function NAME(` to its closing brace. */
function cutFunction(name) {
  const start = SOURCE.indexOf(`\nfunction ${name}(`);
  if (start < 0) throw new Error(`ui/shell-term.js has no function ${name}`);
  let at = SOURCE.indexOf("{", SOURCE.indexOf(")", start));
  let depth = 0;
  for (; at < SOURCE.length; at += 1) {
    if (SOURCE[at] === "{") depth += 1;
    if (SOURCE[at] === "}") {
      depth -= 1;
      if (depth === 0) return SOURCE.slice(start + 1, at + 1);
    }
  }
  throw new Error(`function ${name} does not close`);
}

/* A top-level `let`/`const` on one line. */
function cutValue(name) {
  const found = SOURCE.match(new RegExp(`^(?:let|const) ${name} = .*;$`, "m"));
  if (!found) throw new Error(`ui/shell-term.js has no top-level ${name}`);
  return found[0];
}

/* The lines of `runsOf` that settle a run's ink. */
function cutInk() {
  const from = SOURCE.indexOf("let fgSpec = s.fg;");
  const last = 'const fgPaint = finiteColorClass(fgSpec, fgFall, "fg", bgAsked);';
  const to = SOURCE.indexOf(last, from);
  if (from < 0 || to < 0) throw new Error("runsOf no longer settles its ink as it did");
  return `function inkOf(s) {\n${SOURCE.slice(from, to + last.length)}\nreturn { fgPaint, fgSpec, fgFall, bgAsked };\n}`;
}

const root = new Map();
THEME.palette.forEach((color, index) => root.set(`--term-${index}`, color));
root.set("--term-screen-bg", THEME.bgSolid);

const page = new Function(
  "ROOT",
  [
    "const document = { documentElement: {} };",
    'function getComputedStyle() { return { getPropertyValue: (token) => ROOT.get(token) ?? "" }; }',
    ...VALUES.map(cutValue),
    ...FUNCTIONS.map(cutFunction),
    cutInk(),
    "return { inkOf, termMinContrast };",
  ].join("\n"),
)(root);

function channels(css) {
  const found = css.match(/^rgba?\(\s*([0-9.]+)[\s,]+([0-9.]+)[\s,]+([0-9.]+)/);
  if (!found) throw new Error(`not a colour: ${css}`);
  return [Number(found[1]), Number(found[2]), Number(found[3])];
}

/* The colour a run's ink class or inline value paints (shell.css 16150–16151,
 * `.term-fg-N` → `--term-N`). */
function painted({ cls, inline }) {
  if (inline) return channels(inline);
  if (cls === "term-fg-default") return channels(THEME.fg);
  if (cls === "term-fg-reverse-default") return channels(THEME.bgSolid);
  const index = cls.match(/^term-fg-(\d+)$/);
  if (index) return channels(THEME.palette[Number(index[1])]);
  throw new Error(`an ink class this file does not know: ${cls}`);
}

/* What the run asked for before the lift, painted the same way. */
function asked(fgSpec, fgFall) {
  if (fgSpec?.rgb) return fgSpec.rgb;
  if (fgSpec?.indexed !== undefined) return channels(THEME.palette[fgSpec.indexed]);
  return channels(fgFall === "var(--term-bg-solid)" ? THEME.bgSolid : THEME.fg);
}

const indexed = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 12, 15, 16, 17, 18, 52, 88, 124, 232, 233, 236, 240, 244, 250, 255];
/* The last three inks are lifted, against grounds below, to a colour the
 * search reaches only at its twelfth halving: a port that halves once less
 * paints another colour for them. */
const literal = [[10, 10, 10], [20, 20, 60], [40, 0, 0], [0, 0, 255], [0, 60, 0], [90, 90, 90], [128, 128, 128], [200, 30, 30], [250, 250, 250], [255, 255, 255], [0, 22, 22], [0, 94, 94], [0, 0, 154]];
const colours = [undefined, ...indexed.map((n) => ({ indexed: n })), ...literal.map((rgb) => ({ rgb }))];
const grounds = [undefined, ...[0, 1, 4, 7, 8, 15, 18, 232, 236, 244, 250, 255].map((n) => ({ indexed: n })), ...[[10, 10, 10], [30, 30, 200], [128, 128, 128], [200, 200, 200], [255, 255, 255]].map((rgb) => ({ rgb }))];

const pairs = [];
for (const fg of colours) {
  for (const bg of grounds) {
    for (const reverse of [false, true]) {
      for (const bold of [false, true]) {
        const style = {};
        if (fg !== undefined) style.fg = fg;
        if (bg !== undefined) style.bg = bg;
        if (bold) style.bold = true;
        if (reverse) style.reverse = true;
        const { fgPaint, fgSpec, fgFall } = page.inkOf(style);
        const ink = painted(fgPaint);
        const before = asked(fgSpec, fgFall);
        pairs.push({ style, ink, lifted: ink.some((part, at) => part !== before[at]) });
      }
    }
  }
}

process.stdout.write(
  `${JSON.stringify({
    source: "ui/shell-term.js",
    theme: "tests/fixtures/dom-theme.json",
    bar: page.termMinContrast(),
    lifted: pairs.filter((pair) => pair.lifted).length,
    pairs,
  })}\n`,
);
