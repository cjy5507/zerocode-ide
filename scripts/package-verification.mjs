import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

// A skipped zo job is valid only when the PR's successful change detector
// explicitly found no zo inputs changed. Tags and pushes always owe the gate.
export function requirePackageVerification({ root, changes, zo, quality, required, event }) {
  if (event !== "push" && event !== "pull_request") throw new Error("package event is unknown");
  if (root !== "success") throw new Error(`root verification is ${root ?? "unknown"}`);
  if (changes !== "success") throw new Error(`change detection is ${changes ?? "unknown"}`);
  if (quality !== "success") throw new Error(`workflow quality is ${quality ?? "unknown"}`);
  if (required !== "true" && required !== "false") throw new Error("zo verification requirement is unknown");
  if (event !== "pull_request" && required !== "true") throw new Error("pushes and release tags require zo verification");
  if (zo === "success") return;
  if (event === "pull_request" && required === "false" && zo === "skipped") return;
  throw new Error(`zo verification is ${zo ?? "unknown"}`);
}

// The release lane judges at most MAX_SOLO_JUDGED unlisted red names solo, its two gates counted together
// (tools/release/lane.sh); each CI test leg judges its own (tools/release/ci-solo-judge.sh) and says how many it
// cleared as an output `unlisted-<leg>`. Held here to the lane's bound over the whole run (t-137236): OUTPUTS are
// the jobs' `toJSON(needs.<job>.outputs)`; a leg that judged nothing set no output, and anything but a count is red.
export function requireSoloJudgedWithinBound({ outputs, max }) {
  if (!Number.isInteger(max) || max < 0) throw new Error(`the lane's bound is unknown (${max})`);
  let judged = 0;
  for (const json of outputs) {
    if (typeof json !== "string") throw new Error("a test job's outputs are missing");
    for (const [name, value] of Object.entries(JSON.parse(json))) {
      if (!name.startsWith("unlisted-") || value === "") continue;
      if (!/^\d+$/.test(value)) throw new Error(`${name} is not a count: ${JSON.stringify(value)}`);
      judged += Number(value);
    }
  }
  if (judged > max) {
    throw new Error(`${judged} unlisted red names were judged solo across the run; the release lane judges at most ${max}`);
  }
}

// MAX_SOLO_JUDGED as lane.sh's table spells it, read rather than written here a second time.
export function laneMaxSoloJudged(text) {
  const found = /^MAX_SOLO_JUDGED=(\d+)\b/m.exec(text);
  if (!found) throw new Error("lane.sh names no MAX_SOLO_JUDGED");
  return Number(found[1]);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    requirePackageVerification({
      root: process.env.ROOT_RESULT,
      changes: process.env.CHANGES_RESULT,
      zo: process.env.ZO_RESULT,
      quality: process.env.QUALITY_RESULT,
      required: process.env.ZO_REQUIRED,
      event: process.env.EVENT_NAME,
    });
    requireSoloJudgedWithinBound({
      outputs: [process.env.VERIFY_OUTPUTS, process.env.ZO_OUTPUTS],
      max: laneMaxSoloJudged(readFileSync(new URL("../tools/release/lane.sh", import.meta.url), "utf8")),
    });
    console.log("package verification passed for every required workspace");
  } catch (error) {
    console.error(`package verification refused: ${error.message}`);
    process.exitCode = 1;
  }
}
