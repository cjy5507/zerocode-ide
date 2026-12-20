/* Rebuild `ui/vendor/chart.js` — tree-shaken Chart.js, vendored as one file.
 *
 *   node ui/vendor/build-chart.mjs
 *   node ui/vendor/build-chart.mjs diagram
 *
 * The window has no bundler and no network at runtime (see build-markdown.mjs,
 * whose recipe this follows): the npm half happens HERE, once, in a scratch
 * directory OUTSIDE the checkout, and what lands in the repository is a single
 * IIFE that a lazy `<script src>` loads only when a message carries a chart,
 * plus this script and the licences.
 *
 * What comes out attaches to `window.ZCHART = { Chart }`, drawing purely onto
 * HTML5 `<canvas>` 2D contexts — zero `innerHTML`, zero `eval`, zero workers.
 */

import { spawnSync } from "node:child_process";
import { mkdirSync, writeFileSync, readFileSync, statSync, rmSync, existsSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { tmpdir } from "node:os";

const VENDOR = dirname(fileURLToPath(import.meta.url));
// The small Dagre build of beautiful-mermaid runs offline without workers.
const diagram = process.argv[2] === "diagram";
const asset = diagram ? "diagram" : "chart";
const OUT = join(VENDOR, `${asset}.js`);
const WORK = join(tmpdir(), `zerocode-${asset}-build`);

const DEPS = diagram ? { "beautiful-mermaid": "0.1.3", esbuild: "0.28.2" } : {
  "chart.js": "4.4.9",
  esbuild: "0.28.2",
};

const BROUGHT = diagram ? { "@dagrejs/dagre": "1.1.8", "@dagrejs/graphlib": "2.2.4" } : {
  "@kurkle/color": "0.3.4",
};

const isTool = (name) => name === "esbuild" || name.startsWith("@esbuild/");

const ENTRY = diagram ? `
import { renderMermaid } from "beautiful-mermaid";
self.drawMermaid = renderMermaid;
` : String.raw`
import {
  Chart,
  LineController,
  BarController,
  PieController,
  DoughnutController,
  RadarController,
  ScatterController,
  CategoryScale,
  LinearScale,
  LogarithmicScale,
  RadialLinearScale,
  PointElement,
  LineElement,
  BarElement,
  ArcElement,
  Filler,
  Legend,
  Title,
  Tooltip,
} from "chart.js";

Chart.register(
  LineController,
  BarController,
  PieController,
  DoughnutController,
  RadarController,
  ScatterController,
  CategoryScale,
  LinearScale,
  LogarithmicScale,
  RadialLinearScale,
  PointElement,
  LineElement,
  BarElement,
  ArcElement,
  Filler,
  Legend,
  Title,
  Tooltip,
);

window.ZCHART = { Chart };
`;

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
  `${JSON.stringify({ name: "zerocode-chart-build", private: true, type: "module", dependencies: DEPS, overrides: BROUGHT }, null, 2)}\n`,
);
writeFileSync(join(WORK, "entry.mjs"), ENTRY);

console.log(`installing into ${WORK} …`);
run("npm", ["install", "--ignore-scripts", "--no-audit", "--no-fund", "--silent"], WORK);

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

if (diagram) {
  // Use system fonts only. Remove the two imports before bundling, never
  // rewrite the markup of an answer at runtime.
  const module = join(WORK, installed.get("beautiful-mermaid").path, "dist/index.js");
  const original = readFileSync(module, "utf8");
  const local = original.replace(/const fontImports = \[[\s\S]*?\n  \];/, "const fontImports = [];");
  if (local === original || local.includes("fonts.googleapis.com")) throw new Error("unexpected font imports");
  // Its original estimate assumes a Latin alphabet. Full-width labels
  // need room for a whole em per character in a system font.
  const measured = local.replace("return text.length * fontSize * widthRatio;",
    "return Array.from(text).reduce((w, c) => w + (c.codePointAt(0) >= 0x2e80 ? 1 : widthRatio), 0) * fontSize;");
  if (measured === local) throw new Error("unexpected diagram metrics");
  writeFileSync(module, measured);
}
console.log("bundling …");
run(
  join(WORK, "node_modules", ".bin", "esbuild"),
  ["entry.mjs", "--bundle", "--format=iife", "--minify", "--legal-comments=none", "--target=safari15", "--metafile=meta.json", `--outfile=${OUT}`],
  WORK,
);

const bundled = readFileSync(OUT, "utf8");
for (const smell of ["eval(", "new Function(", "importScripts(", "new Worker("]) {
  if (bundled.includes(smell)) {
    console.error(`\n${OUT} contains forbidden CSP smell: ${smell}`);
    process.exit(1);
  }
}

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
  join(VENDOR, `${asset}-LICENSE`),
  `ui/vendor/${asset}.js is a tree-shaken build of ${diagram ? "beautiful-mermaid for offline diagrams" : "Chart.js for inline chat charts"}.\n` +
    `It contains, in full or in part, the following packages, each under the\n` +
    `notice reproduced beneath its name. Regenerate both this file and the\n` +
    `bundle with \`node ui/vendor/build-chart.mjs${diagram ? " diagram" : ""}\`.\n\n` +
    `${packages.map((one) => `  ${one.name}@${one.version} (${one.licence}) ${one.integrity}`).join("\n")}\n\n` +
    `${packages.map((one) => `${"-".repeat(72)}\n${one.name}@${one.version}\n\n${one.text}\n`).join("\n")}`,
);

console.log(`\n${OUT}  ${statSync(OUT).size} bytes`);
console.log(`${asset}-LICENSE  ${packages.length} packages: ${packages.map((one) => `${one.name} (${one.licence})`).join(", ")}`);
