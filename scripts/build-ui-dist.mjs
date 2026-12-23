import { createHash } from "node:crypto";
import {
  copyFile,
  mkdir,
  readdir,
  readFile,
  rename,
  rm,
  stat,
} from "node:fs/promises";
import { dirname, join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const SOURCE = join(ROOT, "ui");
const DIST = join(SOURCE, "dist");

const BOOT_BUDGET_HEADROOM_BYTES = 64 * 1024;
export const EAGER_SCRIPT_BUDGET_BYTES = 8257051 + BOOT_BUDGET_HEADROOM_BYTES;
export const EAGER_TOTAL_BUDGET_BYTES = 11157952 + BOOT_BUDGET_HEADROOM_BYTES;

// Production web assets, and only production web assets. Keep this list
// explicit: copying ui/ recursively also ships browser fixtures,
// build scripts and local filesystem debris inside the desktop binary.
const FILES = Object.freeze([
  "favicon.ico",
  "favicon.png",
  "answer-charts.js",
  "bots/bots-i18n.js",
  "bots/bots.css",
  "bots/bots.js",
  "bots/characters.js",
  "bots/index.html",
  "bots/markdown.js",
  "bots/virtual-list.js",
  "fonts/Geist-Variable.woff2",
  "fonts/GeistMono-Variable.woff2",
  "fonts/OFL.txt",
  "index.html",
  "marks/LICENSE-lobe-icons.txt",
  "marks/antigravity.svg",
  "marks/claude.svg",
  "marks/codex.svg",
  "marks/zo.svg",
  "shell-boot.js",
  "shell-browser.js",
  "shell-emulator.js",
  "shell-browser-markup.js",
  "shell-menus.js",
  "shell-computer.js",
  "shell-self-act.js",
  "shell-flow.js",
  "shell-focus-layout.css",
  "shell-focus-layout.js",
  "shell-doc.js",
  "shell-markdown-media.js",
  "shell-artifact-tasks.js",
  "shell-artifact-flow.js",
  "shell-i18n.js",
  "shell-i18n-en.js",
  "shell-i18n-es.js",
  "shell-i18n-ja.js",
  "shell-i18n-zh.js",
  "shell-pane-lifecycle.js",
  "shell-input.js",
  "shell-knowledge.js",
  "shell-knowledge-3d.js",
  "shell-knowledge-supply.js",
  "shell-knowledge-universe.js",
  "shell-knowledge-reading.js",
  "shell-explorer-search.js",
  "shell-explorer-tree.js",
  "shell-attach.js",
  "shell-board-now.js",
  "shell-board.js",
  "shell-board-live.js",
  "shell-board-orbit.js",
  "shell-board-schedule.js",
  "shell-explain.js",
  "shell-composer.js",
  "shell-answer-media.js",
  "shell-answer-media.css",
  "shell-conversation-view.js",
  "shell-code-colours.js",
  "shell-path-browser.js",
  "shell-remote.js",
  "shell-remote-link.js",
  "shell-sftp.js",
  "shell-scm.js",
  "shell-secret.js",
  "shell-design.js",
  "shell-settings.js",
  "shell-settings-secrets.js",
  "shell-managed-judgment.js",
  "shell-model-source.js",
  "shell-connections.js",
  "shell-jev.js",
  "shell-inbox.js",
  "shell-status.js",
  "shell-term.js",
  "shell-term-selection.js",
  "shell-update.js",
  "shell-workspace.js",
  "shell.css",
  "shell.js",
  "tokens.css",
  "vendor/answer-diagram.js",
  "vendor/answer-media-LICENSE",
  "vendor/katex.js",
  "vendor/pdf.js",
  "vendor/pdf.worker.js",
  "vendor/purify.js",
  "vendor/chart-LICENSE",
  "vendor/chart.js",
  "vendor/cm6-LICENSE",
  "vendor/cm6.js",
  "vendor/markdown-LICENSE",
  "vendor/markdown.js",
  "vendor/three-LICENSE",
  "vendor/three.js",
]);

// The HTML is the consumer of this allowlist. Matching two producer lists
// cannot detect a newly loaded script omitted by both of them.
async function validateAssets(sourceDir = SOURCE) {
  for (const htmlFile of ["index.html", "bots/index.html"]) {
    const markup = await readFile(join(sourceDir, htmlFile), "utf8");
    const baseDir = dirname(htmlFile) === "." ? "" : dirname(htmlFile);
    for (const [tag] of markup.matchAll(/<(?:script|link)\b[^>]*>/gi)) {
      const reference = tag.match(/\b(?:src|href)\s*=\s*["']([^"']+)["']/i)?.[1];
      if (!reference || /^(?:[a-z]+:|\/\/|#)/i.test(reference)) continue;
      const cleanRef = reference.split(/[?#]/)[0];
      const name = join(baseDir, cleanRef).split(sep).join("/");
      if (!FILES.includes(name)) throw new Error(`${htmlFile} references an unshipped UI asset: ${name}`);
    }
  }
  // The stylesheets are consumers too: a font named by `url()` and left off the
  // list would ship a window drawing the fallback face with no error anywhere.
  for (const sheet of FILES.filter((name) => name.endsWith(".css"))) {
    const css = await readFile(join(sourceDir, sheet), "utf8");
    for (const [, quoted, bare] of css.matchAll(/url\(\s*(?:["']([^"']+)["']|([^)\s]+))\s*\)/gi)) {
      const reference = quoted ?? bare;
      if (/^(?:[a-z]+:|\/\/|#)/i.test(reference)) continue;
      const name = join(dirname(sheet), reference).split(sep).join("/").split(/[?#]/)[0];
      if (!FILES.includes(name)) throw new Error(`${sheet} references an unshipped UI asset: ${name}`);
    }
  }

  // The scripts are consumers as well: the agent marks are named by a string in
  // shell-settings.js, and v1.1.124 shipped a window without them because only
  // the HTML and the stylesheets were read here. A quoted path under one of the
  // asset folders must be on the list.
  for (const script of FILES.filter((name) => name.endsWith(".js") && !name.startsWith("vendor/"))) {
    const source = await readFile(join(sourceDir, script), "utf8");
    for (const [, name] of source.matchAll(/["'`]((?:marks|fonts)\/[\w./-]+)["'`]/g)) {
      if (!FILES.includes(name)) throw new Error(`${script} references an unshipped UI asset: ${name}`);
    }
  }
}

export async function measureBootPayload(sourceDir = SOURCE, files = FILES) {
  const markup = await readFile(join(sourceDir, "index.html"), "utf8");
  const indexHtmlBytes = Buffer.byteLength(markup, "utf8");
  const live = markup.replace(/<!--[\s\S]*?-->/g, "");
  const eagerScripts = [];
  const eagerCss = [];
  for (const [tag] of live.matchAll(/<(script|link)\b[^>]*>/gi)) {
    const kind = tag.slice(1, tag.search(/[\s>]/));
    if (/^script$/i.test(kind)) {
      const src = tag.match(/\bsrc\s*=\s*["']([^"']+)["']/i)?.[1];
      if (!src || /^(?:[a-z]+:|\/\/|#)/i.test(src)) continue;
      const name = src.split(/[?#]/)[0].replace(/^\.\//, "");
      if (!eagerScripts.includes(name)) eagerScripts.push(name);
    } else if (/\brel\s*=\s*["'][^"']*\bstylesheet\b[^"']*["']/i.test(tag)) {
      const href = tag.match(/\bhref\s*=\s*["']([^"']+)["']/i)?.[1];
      if (!href || /^(?:[a-z]+:|\/\/|#)/i.test(href)) continue;
      const name = href.split(/[?#]/)[0].replace(/^\.\//, "");
      if (!eagerCss.includes(name)) eagerCss.push(name);
    }
  }

  let eagerScriptsBytes = 0;
  for (const name of eagerScripts) {
    eagerScriptsBytes += (await stat(join(sourceDir, name))).size;
  }
  let eagerCssBytes = 0;
  for (const name of eagerCss) {
    eagerCssBytes += (await stat(join(sourceDir, name))).size;
  }
  const eagerSet = new Set(eagerScripts);
  const lazyScripts = files.filter((name) => /^(?:shell-.*\.js|vendor\/.*\.js)$/.test(name) && !eagerSet.has(name));
  let lazyScriptsBytes = 0;
  for (const name of lazyScripts) {
    lazyScriptsBytes += (await stat(join(sourceDir, name))).size;
  }
  const eagerTotalBytes = eagerScriptsBytes + eagerCssBytes + indexHtmlBytes;
  return {
    eagerScripts,
    eagerScriptsBytes,
    lazyScripts,
    lazyScriptsBytes,
    eagerCss,
    eagerCssBytes,
    indexHtmlBytes,
    eagerTotalBytes,
  };
}

export function assertBootPayloadBudget(
  payload,
  {
    maxEagerScriptBytes = EAGER_SCRIPT_BUDGET_BYTES,
    maxEagerTotalBytes = EAGER_TOTAL_BUDGET_BYTES,
  } = {},
) {
  if (payload.eagerScriptsBytes > maxEagerScriptBytes) {
    throw new Error(
      `boot payload guard: eager scripts ${payload.eagerScriptsBytes} B exceed budget ${maxEagerScriptBytes} B (+${payload.eagerScriptsBytes - maxEagerScriptBytes} B)`,
    );
  }
  if (payload.eagerTotalBytes > maxEagerTotalBytes) {
    throw new Error(
      `boot payload guard: eager total ${payload.eagerTotalBytes} B exceed budget ${maxEagerTotalBytes} B (+${payload.eagerTotalBytes - maxEagerTotalBytes} B)`,
    );
  }
}

export function formatBootPayloadSummary(payload) {
  return `boot payload: eager scripts ${payload.eagerScriptsBytes} B (${payload.eagerScripts.length} files, budget ${EAGER_SCRIPT_BUDGET_BYTES} B), lazy ${payload.lazyScriptsBytes} B (${payload.lazyScripts.length} files), eager total ${payload.eagerTotalBytes} B (budget ${EAGER_TOTAL_BUDGET_BYTES} B)`;
}

export { FILES };

const portable = (path) => path.split(sep).join("/");

async function filesBelow(root) {
  const found = [];
  const visit = async (directory) => {
    for (const entry of await readdir(directory, { withFileTypes: true })) {
      const path = join(directory, entry.name);
      if (entry.isDirectory()) await visit(path);
      else if (entry.isFile()) found.push(portable(relative(root, path)));
      else throw new Error(`ui dist contains a non-file entry: ${path}`);
    }
  };
  await visit(root);
  return found.sort();
}

async function assertExact(root) {
  const actual = await filesBelow(root);
  const expected = [...FILES].sort();
  if (JSON.stringify(actual) !== JSON.stringify(expected)) {
    throw new Error(
      `ui dist allowlist mismatch\nexpected: ${expected.join(", ")}\nactual:   ${actual.join(", ")}`,
    );
  }

  const digest = createHash("sha256");
  for (const name of expected) {
    const source = await readFile(join(SOURCE, name));
    const built = await readFile(join(root, name));
    if (!source.equals(built)) throw new Error(`ui dist changed ${name}`);
    digest.update(name);
    digest.update("\0");
    digest.update(built);
    digest.update("\0");
  }
  return digest.digest("hex");
}

async function build() {
  // Stage beside the destination so the final rename cannot cross devices.
  const stage = join(SOURCE, `.dist-${process.pid}`);
  await rm(stage, { recursive: true, force: true });
  try {
    for (const name of FILES) {
      const source = join(SOURCE, name);
      if (!(await stat(source)).isFile()) throw new Error(`ui asset is not a file: ${source}`);
      const destination = join(stage, name);
      await mkdir(dirname(destination), { recursive: true });
      await copyFile(source, destination);
    }
    const digest = await assertExact(stage);
    await rm(DIST, { recursive: true, force: true });
    await rename(stage, DIST);
    return digest;
  } finally {
    await rm(stage, { recursive: true, force: true });
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  await validateAssets();
  const payload = await measureBootPayload();
  assertBootPayloadBudget(payload);
  const checkOnly = process.argv.slice(2).includes("--check");
  const digest = checkOnly ? await assertExact(DIST) : await build();
  console.log(`${checkOnly ? "checked" : "built"} ui/dist (${FILES.length} files, sha256 ${digest})`);
  console.log(formatBootPayloadSummary(payload));
}
