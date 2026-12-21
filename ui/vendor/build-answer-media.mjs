/* node ui/vendor/build-answer-media.mjs
 * The desktop loads each of these local assets only when a reply needs it.
 * Like build-chart.mjs, npm and the bundler run in an isolated scratch tree.
 */
import { execFileSync } from "node:child_process";
import { createRequire } from "node:module";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";

const scratch = mkdtempSync(join(tmpdir(), "zc-answer-"));
const vendor = new URL("./", import.meta.url);
const versions = {
  "beautiful-mermaid": "1.1.3", elkjs: "0.11.1", entities: "7.0.1",
  dompurify: "3.5.2", katex: "0.19.1", "pdfjs-dist": "6.5.438", esbuild: "0.28.2",
};
const read = (name) => readFileSync(join(scratch, "node_modules", name), "utf8");
const put = (name, text) => writeFileSync(new URL(name, vendor), text.trimEnd() + "\n");

try {
  const manifest = join(scratch, "package.json");
  writeFileSync(manifest, JSON.stringify({ private: true, dependencies: versions }));
  execFileSync("npm", ["install", "--ignore-scripts", "--no-audit", "--no-fund"], { cwd: scratch });
  const esbuild = createRequire(manifest)("esbuild");
  const { packages } = JSON.parse(readFileSync(join(scratch, "package-lock.json"), "utf8"));
  const licenses = [
    "Rebuild with node ui/vendor/build-answer-media.mjs",
    "The diagram renderer includes elkjs (EPL-2.0). Source: https://github.com/kieler/elkjs/tree/v0.11.1",
  ];
  for (const [pkg, file] of Object.entries({
    "beautiful-mermaid": "LICENSE", elkjs: "LICENSE.md", entities: "LICENSE",
    dompurify: "LICENSE", katex: "LICENSE", "pdfjs-dist": "LICENSE",
  })) {
    const info = packages[`node_modules/${pkg}`];
    if (info.version !== versions[pkg]) throw new Error(`version mismatch for ${pkg}`);
    licenses.push(`${pkg}@${info.version} ${info.integrity}\n${read(`${pkg}/${file}`)}`);
  }
  put("answer-media-LICENSE", licenses.join("\n\n"));
  put("purify.js", read("dompurify/dist/purify.min.js").split("//# sourceMappingURL=")[0]);
  put("katex.js", read("katex/dist/katex.min.js"));
  // PDF.js exposes pdfjsLib and pdfjsWorker itself. A classic script also
  // works in a local WebView that cannot start a module worker.
  for (const name of ["pdf", "pdf.worker"]) {
    const source = read(`pdfjs-dist/legacy/build/${name}.mjs`);
    const result = esbuild.transformSync(source, {
      format: "iife", minify: true, target: "es2022", define: { "import.meta.url": "self.location.href" },
    });
    put(`${name}.js`, result.code);
  }
  // System fonts only. Drop the upstream font requests before bundling.
  const module = join(scratch, "node_modules/beautiful-mermaid/dist/index.js");
  const source = readFileSync(module, "utf8").replace(/@import url\('https:\/\/fonts\.googleapis\.com\/[^']+'\);/g, "");
  if (source.includes("fonts.googleapis")) throw new Error("unexpected diagram font import");
  writeFileSync(module, source);
  const built = esbuild.buildSync({
    stdin: { contents: 'import { renderMermaidSVG } from "beautiful-mermaid"; self.AnswerDiagram = { renderMermaidSVG };', resolveDir: scratch },
    bundle: true, format: "iife", minify: true, target: "es2022", supported: { "template-literal": false }, write: false,
  });
  put("answer-diagram.js", built.outputFiles[0].text);
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
