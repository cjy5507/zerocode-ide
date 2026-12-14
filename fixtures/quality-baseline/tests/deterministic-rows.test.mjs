import assert from "node:assert/strict";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { report, requireDeterministicRows, table } from "../runner.mjs";

const opts = { task: null, repeat: 2 };
const rows = (interventions = null) => Object.keys(table.Tasks).flatMap(task => [1, 2].map(repeat => ({ task, repeat, verified: true, interventions })));

test("deterministic acceptance requires every task/repeat, in any order", () => {
  assert.doesNotThrow(() => requireDeterministicRows(rows(null).reverse(), opts));
  assert.doesNotThrow(() => requireDeterministicRows(rows(0).reverse(), opts));
  assert.doesNotThrow(() => requireDeterministicRows([{ task: "Q5", repeat: 1, verified: true, interventions: null }], { task: "Q5", repeat: 1 }));
  assert.doesNotThrow(() => requireDeterministicRows([{ task: "Q5", repeat: 1, verified: true, interventions: 0 }], { task: "Q5", repeat: 1 }));
});

test("an empty, truncated, duplicated or unexpected cohort is not success", () => {
  assert.throws(() => requireDeterministicRows([], opts));
  assert.throws(() => requireDeterministicRows(rows().slice(1), opts));
  for (const replacement of [rows()[1], { ...rows()[0], task: "unexpected" }, { ...rows()[0], repeat: 0 }]) {
    const cohort = rows(); cohort[0] = replacement;
    assert.throws(() => requireDeterministicRows(cohort, opts));
  }
});

test("a complete cohort still fails on failed judgment, human input, missing key, or invalid interventions", () => {
  for (const change of [
    { verified: false },
    { verified: "true" },
    { interventions: 1 },
    { interventions: -1 },
    { interventions: 0.5 },
    { interventions: "0" },
    { interventions: false },
    { interventions: undefined },
  ]) {
    const cohort = rows(); cohort[0] = { ...cohort[0], ...change };
    assert.throws(() => requireDeterministicRows(cohort, opts));
  }
  const missingKey = rows();
  delete missingKey[0].interventions;
  assert.throws(() => requireDeterministicRows(missingKey, opts));
});

test("Lane A report renders unmeasured and missing-mixed interventions without reporting a 0 sum", async () => {
  const output = await mkdtemp(join(tmpdir(), "quality-baseline-report-"));
  const row = (task, repeat, interventions) => ({
    task,
    repeat,
    verified: true,
    interventions,
    elapsed_ms: 100,
    account: { provider: "scripted-anthropic", label: "hermetic" },
    model: { requested: "claude-sonnet-4-6", effective: "claude-sonnet-4-6", effort: null },
    tokens: { in: 10, out: 5, cached: 0 },
    stream: { queue_max: 1, paint_p95_ms: 2.5 },
    rss_peak_mb: 12.0,
    host: { os: "macos", cpu: "arm64", mem: 16 * 1024 * 1024 * 1024 },
  });
  try {
    const sample = [
      row("Q1", 1, null),
      row("Q1", 2, null),
      row("Q2", 1, null),
      row("Q2", 2, 0),
      row("Q3", 1, null),
      row("Q3", 2, 2),
      row("Q4", 1, 0),
      row("Q4", 2, 0),
      row("Q5", 1, 1),
      row("Q5", 2, 2),
    ];
    await writeFile(join(output, "runs.jsonl"), sample.map(r => JSON.stringify(r)).join("\n") + "\n");
    await report(output);
    const md = await import("node:fs/promises").then(fs => fs.readFile(join(output, "report.md"), "utf8"));
    const lineFor = task => md.split("\n").find(line => line.startsWith(`| ${task} |`));

    assert.match(lineFor("Q1"), /\| 2\/2 · unmeasured · /);
    assert.doesNotMatch(lineFor("Q1"), /· 0 ·/);

    assert.doesNotMatch(lineFor("Q2"), /· 0 ·/);
    assert.match(lineFor("Q2"), /unmeasured \(1\/2 observed\)/);

    assert.doesNotMatch(lineFor("Q3"), /· 2 ·/);
    assert.match(lineFor("Q3"), /unmeasured \(1\/2 observed\)/);

    assert.match(lineFor("Q4"), /\| 2\/2 · 0 · /);
    assert.match(lineFor("Q5"), /\| 2\/2 · 3 · /);
  } finally {
    await rm(output, { recursive: true, force: true });
  }
});
