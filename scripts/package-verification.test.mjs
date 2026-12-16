import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { parse } from "yaml";
import {
  EAGER_SCRIPT_BUDGET_BYTES,
  EAGER_TOTAL_BUDGET_BYTES,
  assertBootPayloadBudget,
  formatBootPayloadSummary,
  measureBootPayload,
} from "./build-ui-dist.mjs";
import { laneMaxSoloJudged, requirePackageVerification, requireSoloJudgedWithinBound } from "./package-verification.mjs";

// A public source snapshot leaves the workflow out, and lists the folders it left out, one a line, in .public-snapshot
// at its top (tools/release/publish-source.sh; tools/release/tests/public_snapshot.py reads it for the Python tests):
// there a test that reads the workflow is skipped and says why. The development repository never has the list, so
// there a workflow that is not there stays red.
const WORKFLOW = new URL("../.github/workflows/verify.yml", import.meta.url);
const leftOut = (await readFile(new URL("../.public-snapshot", import.meta.url), "utf8").catch(() => ""))
  .split(/\s+/).find(folder => folder && WORKFLOW.href.startsWith(new URL(`../${folder}/`, import.meta.url).href));
const workflowLeftOut = leftOut && `this public source snapshot leaves ${leftOut} out (.public-snapshot, written by tools/release/publish-source.sh)`;

test("the package job waits for every workspace it bundles", { skip: workflowLeftOut }, async () => {
  const { jobs } = parse(await readFile(WORKFLOW, "utf8"));
  const predecessors = (name, seen = new Set()) => {
    for (const parent of [jobs[name].needs ?? []].flat()) {
      if (seen.has(parent)) continue;
      seen.add(parent);
      predecessors(parent, seen);
    }
    return seen;
  };
  const waited = predecessors("package-smoke");
  assert(waited.has("verify"), "package-smoke must wait for the root workspace");
  assert(waited.has("zo-ide-verify"), "package-smoke must wait for the bundled zo workspace");
  assert(waited.has("quality-baseline"), "package-smoke must wait for independently judged workflow completion");
  assert.equal(jobs["quality-baseline"]["continue-on-error"] ?? false, false);
});

// A release tag names a commit main's push already ran, and the release lane signs and publishes the release:
// in 2026-11-12..12-06 every one of 54 tag runs re-ran such a commit, all 54 red, a third of the runner time.
test("the workflow runs on main pushes and pull requests only", { skip: workflowLeftOut }, async () => {
  const workflow = parse(await readFile(WORKFLOW, "utf8"));
  assert.deepEqual(workflow.on, { push: { branches: ["main"] }, pull_request: null });
  for (const [name, job] of Object.entries(workflow.jobs)) {
    assert.doesNotMatch(String(job.if ?? ""), /refs\/tags/, `${name} has no tag to wait for`);
  }
});

// zo's job starts with the run. A filter skipped it on a pull request that left zo alone: in 1 of 32 pull request
// runs in 2026-11-12..12-06 (a push was never filtered), and it held every run's zo job back 24 s (median).
test("zo verification starts with the run, and nothing skips it", { skip: workflowLeftOut }, async () => {
  const { jobs } = parse(await readFile(WORKFLOW, "utf8"));
  assert.equal(jobs["zo-ide-verify"].needs, undefined);
  assert.equal(jobs["zo-ide-verify"].if, undefined);
});

// The window shares are planned from each suite's time (ui/tests/window-suite-weights.json, measured on a Mac for
// v1.1.145; 24 suites added since weigh the middle one's 1.7 s). In the first split CI run (v1.1.200) the longest
// share ran 222 s (macOS) and 166 s (Windows) past the mean, and no runner kept a suite's time to plan from again.
// Only the browser legs' verify step is told the file: the cargo legs run no window harness, and a solo re-run in the
// judge step would write its few suites over the whole run's.
test("the browser legs keep each window suite's time", { skip: workflowLeftOut }, async () => {
  const { steps } = parse(await readFile(WORKFLOW, "utf8")).jobs.verify;
  assert.deepEqual(steps.filter(step => step.env?.WINDOW_SUITE_TIMES !== undefined).map(step => [step.id, step.env.WINDOW_SUITE_TIMES]),
    [["verify", "${{ matrix.shard == 'browser' && format('{0}/window-suite-times.json', runner.temp) || '' }}"]],
    "the browser legs' verify step, and no other step or leg, writes each suite's time");
  const upload = steps.find(step => String(step.uses ?? "").startsWith("actions/upload-artifact@") &&
    step.with?.path === "${{ runner.temp }}/window-suite-times.json");
  assert(upload, "an artifact keeps the suites' times");
  assert.equal(upload.if, "always() && matrix.shard == 'browser'", "a red browser leg keeps them too");
  assert.equal(upload.with.name, "window-suite-times-${{ matrix.os }}", "one artifact an OS");
  assert.equal(upload.with["retention-days"], 14);
});

test("the Windows Computer Use acceptance step passes -SkipBuild -SkipVerifiedUnits", { skip: workflowLeftOut }, async () => {
  const { steps } = parse(await readFile(WORKFLOW, "utf8")).jobs.verify;
  const acceptance = steps.find(step => String(step.run ?? "").includes("computer-use-windows-acceptance.ps1"));
  assert(acceptance, "verify must run computer-use-windows-acceptance.ps1");
  assert.match(acceptance.run, /-SkipBuild\b/);
  assert.match(acceptance.run, /-SkipVerifiedUnits\b/);
  assert.equal(
    acceptance.if,
    "matrix.os == 'windows-latest' && matrix.shard == 'cargo' && (steps.verify.outcome == 'success' || steps.judge.outcome == 'success')",
  );
});

test("browser jobs cache Playwright Chromium with a pinned SHA and skip install on cache hit", { skip: workflowLeftOut }, async () => {
  const { jobs } = parse(await readFile(WORKFLOW, "utf8"));
  for (const [name, expectedIf] of [
    ["verify", "matrix.shard == 'browser' && steps.playwright-cache.outputs.cache-hit != 'true'"],
    ["quality-baseline", "steps.playwright-cache.outputs.cache-hit != 'true'"],
  ]) {
    const steps = jobs[name].steps ?? [];
    const cacheIndex = steps.findIndex(step => step.id === "playwright-cache");
    const installIndex = steps.findIndex(step => step.run === "npx playwright install chromium");
    assert(cacheIndex !== -1, `${name} must define a playwright-cache step`);
    assert(installIndex !== -1, `${name} must run npx playwright install chromium`);
    assert(cacheIndex < installIndex, `${name} must run playwright-cache before installing chromium`);
    assert.match(String(steps[cacheIndex].uses ?? ""), /^actions\/cache@[0-9a-f]{40}$/);
    if (name === "verify") {
      assert.equal(steps[cacheIndex].if, "matrix.shard == 'browser'");
    }
    assert.equal(steps[installIndex].if, expectedIf);
  }
});

const passed = { root: "success", zo: "success", quality: "success", event: "push" };

test("package policy permits passed gates on a push and on a pull request", () => {
  assert.doesNotThrow(() => requirePackageVerification(passed));
  assert.doesNotThrow(() => requirePackageVerification({ ...passed, event: "pull_request" }));
});

test("failed, cancelled, missing and skipped results cannot authorize a package", () => {
  for (const event of ["push", "pull_request"]) {
    for (const status of ["failure", "cancelled", "skipped", "pending", undefined]) {
      assert.throws(() => requirePackageVerification({ ...passed, event, root: status }));
      assert.throws(() => requirePackageVerification({ ...passed, event, zo: status }));
      assert.throws(() => requirePackageVerification({ ...passed, event, quality: status }));
    }
  }
  assert.throws(() => requirePackageVerification({ ...passed, event: undefined }), /package event is unknown/);
});

test("the package verifier consumes every dependency result in the workflow", { skip: workflowLeftOut }, async () => {
  const { jobs } = parse(await readFile(WORKFLOW, "utf8"));
  const gate = jobs["package-verification"];
  const step = gate.steps.find(step => step.run === "node scripts/package-verification.mjs");
  assert(step, "the workflow must execute the tested package policy");
  assert.deepEqual(step.env, {
    ROOT_RESULT: "${{ needs.verify.result }}",
    ZO_RESULT: "${{ needs['zo-ide-verify'].result }}",
    QUALITY_RESULT: "${{ needs['quality-baseline'].result }}",
    EVENT_NAME: "${{ github.event_name }}",
    VERIFY_OUTPUTS: "${{ toJSON(needs.verify.outputs) }}",
    ZO_OUTPUTS: "${{ toJSON(needs['zo-ide-verify'].outputs) }}",
  });
});

test("the run judges no more unlisted red names solo than the release lane does", async () => {
  const max = laneMaxSoloJudged(await readFile(new URL("../tools/release/lane.sh", import.meta.url), "utf8"));
  assert(Number.isInteger(max) && max > 0, "lane.sh's own MAX_SOLO_JUDGED");
  const legs = (...counts) => JSON.stringify(Object.fromEntries(counts.map((count, at) => [`unlisted-leg-${at}`, count])));
  const ran = json => ({ json, result: "success" });
  assert.doesNotThrow(() => requireSoloJudgedWithinBound({ outputs: [ran(legs("1", "", "2")), ran(legs("1"))], max: 4 }));
  assert.doesNotThrow(() => requireSoloJudgedWithinBound({ outputs: [ran("{}"), ran("{}")], max: 4 }));
  assert.throws(() => requireSoloJudgedWithinBound({ outputs: [ran(legs("1", "2")), ran(legs("2"))], max: 4 }), /5 unlisted red names/);
  for (const count of ["two", "-1", "1.5", " 1", 1]) {
    assert.throws(() => requireSoloJudgedWithinBound({ outputs: [ran(legs(count)), ran("{}")], max: 4 }), /is not a count/);
  }
  assert.throws(() => requireSoloJudgedWithinBound({ outputs: [ran(legs("1")), ran(undefined)], max: 4 }), /outputs are missing/);
  assert.throws(() => laneMaxSoloJudged("SOLO_RUNS=3\n"), /names no MAX_SOLO_JUDGED/);
});

// A test job that ran hands on an object of counts; what is not an object, `null` too (t-137362), is red.
test("a test job's outputs are an object", () => {
  const zo = (json, result) => () =>
    requireSoloJudgedWithinBound({ outputs: [{ json: "{}", result: "success" }, { json, result }], max: 4 });
  assert.doesNotThrow(zo("{}", "success"));
  assert.throws(zo("null", "success"), /a success test job's outputs are not an object: null/);
  assert.throws(zo("null", "skipped"), /a skipped test job's outputs are not an object: null/);
  assert.throws(zo("", "success"), SyntaxError);
  for (const json of ["[]", "[\"1\"]", "3", "\"3\""]) assert.throws(zo(json, "success"), /outputs are not an object/);
});

/* A red verify step passes only through a solo judgment that ran and passed (t-137236). A job whose verify step
 * may fail without failing the job ends with the guard over that step and its judge step, and every step a step
 * reads (`steps.<id>.`) is one before it: a misnamed id reads as an empty outcome, and a skipped judge step would
 * otherwise leave a red test green. */
const soloJudgeProblems = workflow => {
  const problems = [];
  for (const [name, job] of Object.entries(workflow.jobs)) {
    const steps = job.steps ?? [];
    const verifies = steps.filter(step => String(step.run ?? "").includes("verify-every-recipe.sh"));
    if (verifies.length > 1) problems.push(`${name}: ${verifies.length} verify steps`);
    const ids = new Set();
    steps.forEach((step, at) => {
      for (const [, id] of JSON.stringify(step).matchAll(/steps\.([A-Za-z_][\w-]*)\./g)) {
        if (!ids.has(id)) problems.push(`${name}: step ${at} reads steps.${id}, which no step before it is`);
      }
      if (step.id) ids.add(step.id);
    });
    const forgiven = steps.filter(step => step["continue-on-error"]);
    if (forgiven.length === 0) continue;
    if (forgiven.length > 1 || forgiven[0] !== verifies[0] || forgiven[0].id !== "verify") {
      problems.push(`${name}: only its verify step, id verify, may fail without failing the job`);
    }
    // bash, whose GitHub default runs -o pipefail: in the shell a runner falls back to, `| tee` would swallow a
    // red verify step (macOS: bash with no pipefail), and the guard would read no outcomes (Windows: pwsh).
    for (const id of ["verify", "solo-time", "judge"]) {
      if (steps.find(step => step.id === id)?.shell !== "bash") problems.push(`${name}: its ${id} step does not run in bash`);
    }
    for (const verb of ["--record", "--guard"]) {
      if (!steps.some(step => String(step.run ?? "").includes(`ci-solo-judge.sh ${verb} `) && step.shell === "bash")) {
        problems.push(`${name}: its ${verb} step does not run in bash`);
      }
    }
    // What the judgment reads, written before it reads it: when the job began (in pwsh `date +%s` fails, and
    // solo-time could tell no time left), solo-time's minutes, on a red verify step only and into its outputs, and
    // the record told the judge step's outcome, so a cancelled judgment is recorded as cancelled (t-137362).
    if (!steps.some(step => step.run === 'echo "JOB_STARTED=$(date +%s)" >> "$GITHUB_ENV"' && step.shell === "bash")) {
      problems.push(`${name}: no bash step writes when the job began`);
    }
    const soloTime = steps.find(step => step.id === "solo-time");
    if (soloTime?.if !== "steps.verify.outcome == 'failure'" || !/ci-solo-judge\.sh --time .* >> "\$GITHUB_OUTPUT"$/.test(soloTime.run ?? "")) {
      problems.push(`${name}: solo-time does not write its minutes on a red verify step`);
    }
    const record = steps.find(step => String(step.run ?? "").includes("ci-solo-judge.sh --record "));
    if (record?.if !== "always() && steps.verify.outcome == 'failure'" || !String(record.run).endsWith(' "$JUDGE"') ||
        record.env?.JUDGE !== "${{ steps.judge.outcome }}") {
      problems.push(`${name}: the record does not follow every red verify step with the judge step's outcome`);
    }
    const judge = steps.find(step => step.id === "judge");
    if (judge?.if !== "steps.verify.outcome == 'failure'" || !String(judge.run ?? "").includes("ci-solo-judge.sh --judge ")) {
      problems.push(`${name}: no judge step runs on a red verify step`);
    }
    // A number even where solo-time was skipped (a green verify step): no document says a skipped step's limit
    // goes unread, and fromJSON('') is an error — which would turn every green run red.
    if (judge && judge["timeout-minutes"] !== "${{ fromJSON(steps.solo-time.outputs.minutes || '1') }}") {
      problems.push(`${name}: the judge step's limit is not solo-time's minutes, one when it said none`);
    }
    // Every leg names its count of unlisted names (SOLO_LEG) by an output the job declares: a leg left out would
    // judge its names unseen by package-verification's bound.
    const leg = judge?.env?.SOLO_LEG ?? "";
    const legs = [{}];
    for (const [key, values] of Object.entries(job.strategy?.matrix ?? {})) {
      legs.splice(0, legs.length, ...legs.flatMap(at => [values].flat().map(value => ({ ...at, [key]: value }))));
    }
    const declared = Object.fromEntries(legs.map(at => {
      const output = `unlisted-${leg.replace(/\$\{\{ matrix\.(\w+) \}\}/g, (_, key) => at[key])}`;
      return [output, `\${{ steps.judge.outputs.${output} }}`];
    }));
    if (!leg || new Set(Object.keys(declared)).size !== legs.length ||
        JSON.stringify(Object.entries(job.outputs ?? {}).filter(([key]) => key.startsWith("unlisted-")).sort()) !==
        JSON.stringify(Object.entries(declared).sort())) {
      problems.push(`${name}: its outputs are not one unlisted-<SOLO_LEG> count a leg`);
    }
    const guard = steps.at(-1);
    if (guard.if !== "always()" || !/ci-solo-judge\.sh --guard "\$VERIFY" "\$JUDGE"$/.test(guard.run ?? "") ||
        guard.env?.VERIFY !== "${{ steps.verify.outcome }}" || guard.env?.JUDGE !== "${{ steps.judge.outcome }}") {
      problems.push(`${name}: its last step is not the guard over the verify and judge steps`);
    }
  }
  return problems;
};

test("a red verify step passes only through a solo judgment that ran and passed", { skip: workflowLeftOut }, async () => {
  const workflow = parse(await readFile(WORKFLOW, "utf8"));
  assert.deepEqual(soloJudgeProblems(workflow), []);
  const judged = Object.keys(workflow.jobs).filter(name => workflow.jobs[name].steps?.some(step => step["continue-on-error"]));
  assert.deepEqual(judged, ["verify", "zo-ide-verify"], "both test jobs judge their red recipes solo");
  const mutated = (name, change) => {
    const copy = structuredClone(workflow);
    change(copy.jobs[name].steps);
    return soloJudgeProblems(copy);
  };
  for (const name of judged) {
    const at = (steps, id) => steps.findIndex(step => step.id === id);
    const started = steps => steps.findIndex(step => String(step.run ?? "").includes("JOB_STARTED="));
    const record = steps => steps.find(step => String(step.run ?? "").includes("ci-solo-judge.sh --record "));
    const cases = {
      "the job's start left out": steps => steps.splice(started(steps), 1),
      "the job's start out of bash": steps => { delete steps[started(steps)].shell; },
      "solo-time on a green verify step too": steps => { delete steps[at(steps, "solo-time")].if; },
      "solo-time's minutes not written": steps => {
        steps[at(steps, "solo-time")].run = steps[at(steps, "solo-time")].run.replace(' >> "$GITHUB_OUTPUT"', "");
      },
      "the record on success only": steps => { delete record(steps).if; },
      "the record not told the judge step's outcome": steps => { delete record(steps).env.JUDGE; },
      "the guard left out": steps => steps.pop(),
      "the guard not last": steps => steps.push({ run: "true" }),
      "the guard on success only": steps => { delete steps.at(-1).if; },
      "the guard reading a misnamed judge step": steps => { steps.at(-1).env.JUDGE = "${{ steps.judgement.outcome }}"; },
      "the judge step renamed": steps => { steps[at(steps, "judge")].id = "judgement"; },
      "the judge step's limit read from a misnamed step": steps => {
        steps[at(steps, "judge")]["timeout-minutes"] = "${{ fromJSON(steps.solo_time.outputs.minutes || '1') }}";
      },
      "the judge step's limit empty when solo-time said none": steps => {
        steps[at(steps, "judge")]["timeout-minutes"] = "${{ fromJSON(steps.solo-time.outputs.minutes) }}";
      },
      "the judge step on another condition": steps => { steps[at(steps, "judge")].if = "steps.verify.outcome == 'cancelled'"; },
      "a second verify step": steps => steps.splice(at(steps, "verify"), 0, { ...steps[at(steps, "verify")], id: "verify-again" }),
      "another step forgiven": steps => { steps[0]["continue-on-error"] = true; },
      "the verify step out of bash": steps => { delete steps[at(steps, "verify")].shell; },
      "the guard out of bash": steps => { delete steps.at(-1).shell; },
      "two legs one count": steps => { steps[at(steps, "judge")].env.SOLO_LEG = "${{ matrix.os }}"; },
    };
    for (const [change, edit] of Object.entries(cases)) {
      assert.notDeepEqual(mutated(name, edit), [], `${name}: ${change} must be refused`);
    }
    const unseen = structuredClone(workflow);
    delete unseen.jobs[name].outputs[Object.keys(unseen.jobs[name].outputs).at(-1)];
    assert.notDeepEqual(soloJudgeProblems(unseen), [], `${name}: a leg with no output must be refused`);
  }
});

test("verify cargo shard skips npm cache, quality-baseline skips just, and install-action uses a Windows-safe pinned SHA", { skip: workflowLeftOut }, async () => {
  const { jobs } = parse(await readFile(WORKFLOW, "utf8"));

  const verifySetupNode = (jobs.verify.steps ?? []).filter(step => String(step.uses ?? "").startsWith("actions/setup-node@"));
  assert(verifySetupNode.length > 0, "verify must run actions/setup-node");
  for (const step of verifySetupNode) {
    if (step.with?.cache !== undefined && step.with.cache !== "") {
      const gatedOnBrowser = String(step.if ?? "").includes("matrix.shard == 'browser'") ||
        String(step.with.cache).includes("matrix.shard == 'browser'");
      assert(gatedOnBrowser, "verify actions/setup-node must not enable npm cache on the cargo shard");
      assert.notEqual(step.with.cache, "npm", "verify actions/setup-node must not enable cache: npm unconditionally");
    }
  }

  const qualitySteps = jobs["quality-baseline"].steps ?? [];
  assert.equal(
    qualitySteps.some(step => String(step.uses ?? "").startsWith("taiki-e/install-action@")),
    false,
    "quality-baseline must not install just",
  );
  assert.equal(
    qualitySteps.some(step => /\bjust\b/.test(String(step.run ?? ""))),
    false,
    "quality-baseline must not invoke just",
  );
  assert(
    qualitySteps.some(step => step.run === "node fixtures/quality-baseline/runner.mjs --lane a --repeat 2"),
    "quality-baseline must invoke fixtures/quality-baseline/runner.mjs directly",
  );

  for (const [name, job] of Object.entries(jobs)) {
    const steps = job.steps ?? [];
    const installedTools = [];
    for (const step of steps) {
      const uses = String(step.uses ?? "");
      if (!uses.startsWith("taiki-e/install-action@")) continue;
      assert.match(uses, /^taiki-e\/install-action@[0-9a-f]{40}$/, `${name}: taiki-e/install-action must be pinned to a 40-char SHA`);
      assert.notEqual(
        uses.split("@")[1],
        "9d3c324c3d96aa345b0602e11b7ca196bcd2d282",
        `${name}: must not use the old taiki-e/install-action SHA that fails on Windows without unzip`,
      );
      assert(
        typeof step.with?.tool === "string" && step.with.tool.trim().length > 0,
        `${name}: taiki-e/install-action must specify a non-empty tool`,
      );
      installedTools.push(...step.with.tool.split(/[\s,]+/).filter(Boolean));
    }
    if (name !== "quality-baseline" && steps.some(step => /\bjust\b/.test(String(step.run ?? "")))) {
      assert(
        installedTools.includes("just"),
        `${name}: job invokes just and must install tool: just via taiki-e/install-action`,
      );
    }
  }
});

test("boot payload budget guard passes on the repository ui tree and rejects over-budget payloads", async () => {
  const payload = await measureBootPayload();
  assert.doesNotThrow(() => assertBootPayloadBudget(payload));
  assert(payload.eagerScriptsBytes > 0 && payload.eagerScriptsBytes <= EAGER_SCRIPT_BUDGET_BYTES);
  assert(payload.eagerTotalBytes > payload.eagerScriptsBytes && payload.eagerTotalBytes <= EAGER_TOTAL_BUDGET_BYTES);
  assert(payload.lazyScripts.includes("shell-knowledge-3d.js"));
  assert(payload.lazyScripts.includes("shell-knowledge-supply.js"));
  assert(payload.lazyScripts.includes("shell-knowledge-universe.js"));
  assert(payload.lazyScripts.includes("shell-knowledge-reading.js"));
  assert(payload.lazyScripts.includes("shell-board-orbit.js"));
  assert.match(formatBootPayloadSummary(payload), /^boot payload: eager scripts \d+ B/);

  assert.throws(
    () => assertBootPayloadBudget({ ...payload, eagerScriptsBytes: EAGER_SCRIPT_BUDGET_BYTES + 1 }),
    /eager scripts \d+ B exceed budget/,
  );
  assert.throws(
    () => assertBootPayloadBudget({ ...payload, eagerTotalBytes: EAGER_TOTAL_BUDGET_BYTES + 1 }),
    /eager total \d+ B exceed budget/,
  );
});
