import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { access, mkdir, readFile, writeFile } from "node:fs/promises";
import { delimiter, dirname, join, resolve } from "node:path";
import { homedir } from "node:os";
import { fileURLToPath } from "node:url";
import { run } from "./window-tools.mjs";
import { runRealBaseline } from "./real-runner.mjs";
export const BASE = dirname(fileURLToPath(import.meta.url));
export const ROOT = resolve(BASE, "../..");
export const table = JSON.parse(await readFile(join(BASE, "baseline.json"), "utf8"));
export function options(args) {
  const result = { lane: "a", repeat: table.Limits.default_repeat, task: null };
  for (let i = 0; i < args.length; i += 2) {
    assert(["--lane", "--task", "--repeat"].includes(args[i]) && args[i + 1], "usage: just baseline [--lane a] [--task Q1..Q6] [--repeat k]");
    result[args[i].slice(2)] = args[i + 1];
  }
  assert.equal(result.lane, "a", "use the real baseline entry for Lane B");
  assert(!result.task || table.Tasks[result.task], "unknown task");
  result.repeat = Number(result.repeat);
  assert(Number.isInteger(result.repeat) && result.repeat > 0 && result.repeat <= table.Limits.max_repeat, "invalid repeat");
  return result;
}

export function hasAcceptedInterventions(row) {
  return row !== null && typeof row === "object"
    && Object.hasOwn(row, "interventions")
    && (row.interventions === null || row.interventions === 0);
}

export function formatInterventions(selected) {
  const observed = selected
    .map(row => row.interventions)
    .filter(value => Number.isInteger(value) && value >= 0);
  if (observed.length === 0) return "unmeasured";
  if (observed.length < selected.length) return `unmeasured (${observed.length}/${selected.length} observed)`;
  return String(observed.reduce((n, value) => n + value, 0));
}

export function requireDeterministicRows(rows, opts) {
  const tasks = opts.task ? [opts.task] : Object.keys(table.Tasks);
  assert(tasks.length > 0 && Number.isInteger(opts.repeat) && opts.repeat > 0, "no deterministic runs requested");
  const expected = new Set(tasks.flatMap(task => Array.from({ length: opts.repeat }, (_, index) => JSON.stringify([task, index + 1]))));
  assert.equal(rows.length, expected.size, "incomplete deterministic task/repeat coverage");
  for (const row of rows) {
    assert(expected.delete(JSON.stringify([row.task, row.repeat])), "unexpected or duplicate deterministic task/repeat");
    assert(row.verified === true && hasAcceptedInterventions(row), "failed baseline verdict");
  }
  assert.equal(expected.size, 0, "missing deterministic runs");
  return rows;
}
export async function newOutput() {
  const path = join(BASE, "out", `${new Date().toISOString().replaceAll(":", "-")}-${process.pid}`);
  await mkdir(path, { recursive: true });
  return path;
}
export async function build(output) {
  const wrapper = join(homedir(), "Library/Caches/dev.zerocode.app/build-coordination/run.py");
  let coordinated = true;
  try { await access(wrapper); } catch { assert.equal(process.env.CI, "true", "local build coordinator is required"); coordinated = false; }
  const cargo = (args, cwd) => coordinated
    ? run("python3", [wrapper, "cargo", ...args], { cwd })
    : run("cargo", args, { cwd });
  const shims = join(output, "shims");
  const transport = await cargo(["run", "-p", "zerocode-core", "--example", "quality_baseline_shims", "--", shims], ROOT);
  await writeFile(join(output, "shims-build.log"), transport.stdout + transport.stderr);
  process.env.PATH = `${shims}${delimiter}${process.env.PATH}`;
  const result = await cargo(["test", "-p", "zo-ide", "--test", "quality_baseline", "--no-run", "--message-format=json"], join(ROOT, "zo-ide"));
  await writeFile(join(output, "build.log"), result.stdout + result.stderr);
  const artifacts = result.stdout.split("\n").flatMap(line => { try { return [JSON.parse(line)]; } catch { return []; } });
  const executable = artifacts.find(row => row.reason === "compiler-artifact" && row.target.name === "quality_baseline" && row.executable)?.executable;
  assert(executable, "quality_baseline test executable was not built");
  return executable;
}
export async function execute(executable, args, env) {
  const code = await new Promise((done, reject) => {
    const child = spawn(executable, args, { cwd: ROOT, env: { ...process.env, ...env }, stdio: "inherit" });
    child.on("error", reject); child.on("close", done);
  });
  assert.equal(code, 0, `${executable} exited ${code}`);
}
export async function zo(executable, output, task, repeat) {
  await execute(executable, ["--test-threads=1"], { BASELINE_OUT: output, BASELINE_REPEAT: String(repeat), BASELINE_TASK: task ?? "" });
}
export async function report(output) {
  const rows = (await readFile(join(output, "runs.jsonl"), "utf8")).trim().split("\n").filter(Boolean).map(JSON.parse);
  const models = [...new Set(rows.map(row => row.account.provider + ":" + row.model.effective))].sort();
  const tasks = [...new Set(rows.map(row => row.task))].sort();
  let text = "# Lane A — deterministic, zero provider spend\n\n";
  text += "Each cell: verified k/k · interventions (sum when all observed, else unmeasured) · elapsed ms (min of N) · tokens in/out/cached (sum) · queue max · paint p95 ms (min of N) · live heap MiB (max sampled) · host RAM GiB. First-visible means first PTY render byte after submission, including composer echo.\n\n";
  text += `| Task | ${models.join(" | ")} |\n|---|${models.map(() => "---").join("|")}|\n`;
  for (const task of tasks) {
    const cells = models.map(model => {
      const selected = rows.filter(row => row.task === task && `${row.account.provider}:${row.model.effective}` === model);
      if (!selected.length) return "—";
      const sum = f => selected.reduce((n, row) => n + f(row), 0);
      const min = f => Math.min(...selected.map(f)).toFixed(3);
      const max = f => Math.max(...selected.map(f));
      return `${selected.filter(row => row.verified).length}/${selected.length} · ${formatInterventions(selected)} · ${Math.min(...selected.map(r => r.elapsed_ms))} ms · ${sum(r => r.tokens.in)}/${sum(r => r.tokens.out)}/${sum(r => r.tokens.cached)} · q ${max(r => r.stream.queue_max)} · paint ${min(r => r.stream.paint_p95_ms)} ms · heap ${max(r => r.rss_peak_mb).toFixed(3)} MiB · RAM ${(max(r => r.host.mem) / table.Limits.bytes_per_mb / 1024).toFixed(1)} GiB`;
    });
    text += `| ${task} | ${cells.join(" | ")} |\n`;
  }
  text += "\nEvery row is validated with baseline::Fields (serde). Unobserved human intervention stays null (reported as unmeasured, never summed to 0 across missing rows). zo paint is frame draw-to-flush time (probe enabled); queue counts pending render-channel blocks plus rendered lines. Window paint is pane submission-to-engine-Paint completion, from CDP timeline marks; queue counts submitted pane frames awaiting paint. Window rows use an isolated pane replay of each verified task result, not native WKWebView timing. The existing rss_peak_mb field is the maximum sampled turn-end live malloc bytes from exact heap --showSizes classes, not process RSS or a continuous high-water mark; window rows take the larger zo/renderer sample, not their sum. Chromium PartitionAlloc/V8 mappings are outside its malloc histogram. Heap collection overhead is excluded from workflow elapsed time. Host CPU is architecture; host RAM is bytes from hw.memsize. Heap sampling currently requires macOS and fails explicitly elsewhere (no RSS fallback). Q5 is a scripted window tool sequence and consumes zero model tokens. Browser and ledger transports use isolated deterministic endpoints; Chromium renders real DOM/PNG, while native WKWebView and live ledger persistence are outside lane A. Q3 destroys the renderer, restores the interrupted pane and resumes a SIGTERM-interrupted zo conversation. This report contains no real-provider results; Lane B writes separate evidence.\n";
  await writeFile(join(output, "report.md"), text);
  return rows;
}
if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const args = process.argv.slice(2);
  if (args[args.indexOf("--lane") + 1] === "b") {
    const controller = new AbortController();
    const cancel = () => controller.abort();
    process.on("SIGINT", cancel);
    process.on("SIGTERM", cancel);
    try {
      const result = await runRealBaseline(args, { signal: controller.signal });
      console.log(join(result.output, "report.md"));
      if (controller.signal.aborted || result.rows.length === 0 || !result.rows.every(row => row.verified)) process.exitCode = 1;
    } finally {
      process.off("SIGINT", cancel);
      process.off("SIGTERM", cancel);
    }
  } else {
    const opts = options(args);
    const output = await newOutput();
    console.log(`Baseline evidence: ${output}`);
    try {
      const binary = await build(output);
      await zo(binary, output, opts.task, opts.repeat);
      await execute("node", [join(ROOT, "ui/tests/baseline.mjs"), "--out", output, ...(opts.task ? ["--task", opts.task] : []), "--repeat", String(opts.repeat)], {});
      await execute(binary, ["record_schema_is_closed_and_secret_free", "--test-threads=1"], { BASELINE_VALIDATE: join(output, "runs.jsonl") });
      const rows = await report(output);
      requireDeterministicRows(rows, opts);
      console.log(join(output, "report.md"));
    } catch (error) {
      try { await report(output); } catch { /* Build/setup failed before any run record existed. */ }
      throw error;
    }
  }
}
