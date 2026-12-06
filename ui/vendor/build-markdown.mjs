/* Rebuild `ui/vendor/markdown.js` — the markdown reader, vendored as one file.
 *
 *   node ui/vendor/build-markdown.mjs
 *
 * The window has no bundler and no network at runtime (see build-cm6.mjs, whose
 * recipe this follows): the npm half happens HERE, once, in a scratch directory
 * OUTSIDE the checkout, and what lands in the repository is a single IIFE that a
 * plain `<script src>` can take, plus this script and the licences.
 *
 * What comes out attaches to `window.MDIT`, and its whole surface is one
 * function: `parse(text)` answers markdown-it's token list. Nothing of
 * markdown-it's renderer is called — the window builds its own nodes from the
 * tokens (`paintMarkdownTokens`, shell-doc.js) and never hands the browser a
 * string of HTML.
 *
 * Why this parser and these two changes to it (2026-12-06, window artifact
 * p-a51d4eba58110837): the scanner the window wrote for itself drew 219 of
 * CommonMark's 652 examples as the specification draws them; markdown-it draws
 * all of them. Two rules are not the specification's, on purpose:
 *
 *   - `markdown-it-cjk-friendly`: a bold run that ends in a quote or a bracket
 *     and is followed by a Korean particle (`**"가독성"**이며`) closes. Plain
 *     CommonMark leaves the asterisks standing; the scanner closed it.
 *   - `lheading` off: a row of dashes right under a sentence is a rule, as the
 *     scanner read it, and never turns that sentence into a heading. An agent
 *     writes its headings with `#`.
 *
 * Measured before committing anything: the byte count of the output is printed
 * at the end.
 */

import { spawnSync } from "node:child_process";
import { mkdirSync, writeFileSync, readFileSync, statSync, rmSync, existsSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { tmpdir } from "node:os";

const VENDOR = dirname(fileURLToPath(import.meta.url));
const OUT = join(VENDOR, "markdown.js");
/* Outside the checkout on purpose, as the editor's build is. */
const WORK = join(tmpdir(), "zerocode-markdown-build");

/* Pinned, so re-running this on another machine produces the same reader. */
const DEPS = {
  "markdown-it": "15.0.3",
  "markdown-it-cjk-friendly": "3.0.0",
  esbuild: "0.28.2",
};

/* What those bring with them, pinned too: the install must match this list to
 * the version, so nothing drifts in underneath. `argparse` is markdown-it's
 * command line and is installed, never bundled (the bundle's own list below is
 * read off esbuild's account of what it took). */
const BROUGHT = {
  argparse: "3.0.4",
  entities: "8.1.0",
  "get-east-asian-width": "1.7.0",
  "linkify-it": "6.1.0",
  mdurl: "2.1.0",
  "punycode.js": "2.3.1",
  "uc.micro": "3.0.0",
};

const isTool = (name) => name === "esbuild" || name.startsWith("@esbuild/");

/* The entry: two readers, each built the first time it is asked — the full one
 * for painting (`parse`), and a block-only one (`parseBlocks`, inline rules
 * off) for `settledCut` while an answer streams, where only top-level block
 * boundaries are read. `html: true` only so a tag arrives as a token of its
 * own; the painter decides what a tag may be and draws the rest as text. */
const ENTRY = String.raw`
import MarkdownIt from "markdown-it"
import cjkFriendly from "markdown-it-cjk-friendly"
let reader = null
let blocks = null
const make = () => new MarkdownIt({ html: true, linkify: false, typographer: false, breaks: false }).disable("lheading")
const read = () => {
  const one = make().use(cjkFriendly)
  one.core.ruler.disable(["linkify", "replacements", "smartquotes"])
  return one
}
const readBlocks = () => {
  const one = make()
  one.core.ruler.disable(["inline", "linkify", "replacements", "smartquotes", "text_join"])
  return one
}
window.MDIT = {
  parse: (text) => (reader ??= read()).parse(text, {}),
  parseBlocks: (text) => (blocks ??= readBlocks()).parse(text, {}),
}
`;

/* `linkify: false` is fixed above — the window links bare paths and URLs in its
 * own pass (`appendHelperProseText`) so they open through `mdLink` rather than
 * `<a href>`. Aliasing `linkify-it` to an empty stub drops 11 KB of unused TLD
 * tables and skips compiling them when the reader first wakes. */
const NO_LINKIFY = "export class LinkifyIt {}\n";

const run = (command, args, cwd) => {
  const done = spawnSync(command, args, { cwd, stdio: "inherit" });
  if (done.status !== 0) {
    console.error(`\n${command} ${args.join(" ")} failed (${done.status})`);
    process.exit(1);
  }
};

rmSync(WORK, { recursive: true, force: true });
mkdirSync(WORK, { recursive: true });
writeFileSync(
  join(WORK, "package.json"),
  `${JSON.stringify({ name: "zerocode-markdown-build", private: true, type: "module", dependencies: DEPS, overrides: BROUGHT }, null, 2)}\n`,
);
writeFileSync(join(WORK, "entry.mjs"), ENTRY);
writeFileSync(join(WORK, "no-linkify.mjs"), NO_LINKIFY);

console.log(`installing into ${WORK} …`);
run("npm", ["install", "--no-audit", "--no-fund", "--silent"], WORK);

/* The install, read back from its lockfile: each package must be one of the two
 * lists at its version, and each listed one must be there. */
const lock = JSON.parse(readFileSync(join(WORK, "package-lock.json"), "utf8"));
const pinned = { ...DEPS, ...BROUGHT };
const installed = new Map();
for (const [path, entry] of Object.entries(lock.packages ?? {})) {
  if (path === "" || (entry.optional && isTool(path.split("node_modules/").pop()))) continue;
  const name = path.split("node_modules/").pop();
  if (pinned[name] !== entry.version) {
    console.error(`\nthe install brought ${name}@${entry.version} (${path}), which this recipe does not pin`);
    process.exit(1);
  }
  installed.set(name, { path, version: entry.version, integrity: entry.integrity });
}
const missing = Object.keys(pinned).filter((name) => !installed.has(name));
if (missing.length) {
  console.error(`\npinned and not installed: ${missing.join(", ")}`);
  process.exit(1);
}

console.log("bundling …");
run(
  join(WORK, "node_modules", ".bin", "esbuild"),
  ["entry.mjs", "--bundle", "--alias:linkify-it=./no-linkify.mjs", "--format=iife", "--minify", "--legal-comments=none", "--target=safari15", "--metafile=meta.json", `--outfile=${OUT}`],
  WORK,
);

/* The licences travel with the code — of the packages the bundle really holds,
 * read off esbuild's own account of its inputs rather than typed. They are not
 * one holder's, so each text is reproduced under its package, with the
 * package's integrity as the install's lockfile recorded it. */
const inputs = Object.keys(JSON.parse(readFileSync(join(WORK, "meta.json"), "utf8")).inputs);
const held = [...new Set(inputs.filter((path) => path.includes("node_modules/")).map((path) => {
  const rest = path.split("node_modules/").pop();
  return rest.startsWith("@") ? rest.split("/").slice(0, 2).join("/") : rest.split("/")[0];
}))].sort();
const ALLOWED = new Set(["MIT", "BSD-2-Clause"]);
const LICENCE_NAMES = ["LICENSE", "LICENSE.txt", "LICENSE-MIT.txt", "license", "LICENSE.md"];
const packages = held.map((name) => {
  const entry = installed.get(name);
  if (!entry) {
    console.error(`\nthe bundle holds ${name}, which the install did not pin`);
    process.exit(1);
  }
  const folder = join(WORK, entry.path);
  const licence = JSON.parse(readFileSync(join(folder, "package.json"), "utf8")).license;
  const file = LICENCE_NAMES.map((one) => join(folder, one)).find((one) => existsSync(one));
  if (!ALLOWED.has(licence) || !file) {
    console.error(`\n${name}@${entry.version}: licence ${licence}${file ? "" : ", and no licence file"} — this notice cannot cover it`);
    process.exit(1);
  }
  return { name, ...entry, licence, text: readFileSync(file, "utf8").trim() };
});

writeFileSync(
  join(VENDOR, "markdown-LICENSE"),
  `ui/vendor/markdown.js is a build of markdown-it and its CJK emphasis\n` +
    `amendment. It contains, in full or in part, the following packages, each\n` +
    `under the notice reproduced beneath its name. Regenerate both this file and\n` +
    `the bundle with \`node ui/vendor/build-markdown.mjs\`.\n\n` +
    `${packages.map((one) => `  ${one.name}@${one.version} (${one.licence}) ${one.integrity}`).join("\n")}\n\n` +
    `${packages.map((one) => `${"-".repeat(72)}\n${one.name}@${one.version}\n\n${one.text}\n`).join("\n")}`,
);

console.log(`\n${OUT}  ${statSync(OUT).size} bytes`);
console.log(`markdown-LICENSE  ${packages.length} packages: ${packages.map((one) => `${one.name} (${one.licence})`).join(", ")}`);
