// Orca host API 1.10: a worker may read the set of active agents, including
// their provider session IDs. Only write local rows while explicitly enabled.
// The IDE resolves each ID inside its own provider stores. Never export a
// transcript, terminal buffer, process, account, credential or file path.
import { mkdir, rename, rm, writeFile, lstat } from "node:fs/promises";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { homedir } from "node:os";
import { randomUUID } from "node:crypto";

const contract = JSON.parse(readFileSync(new URL("./contract.json", import.meta.url), "utf8"));
let active;

export async function snapshot(host) {
  const { workspaces } = await host.call("workspace.list", { includeStatus: true });
  const sessions = new Map();
  // Orca can omit hostId on a local project-group folder. Resolve that
  // project's actual host instead of treating an unknown host as local.
  let projects;
  for (const workspace of workspaces) {
    if (workspace.status?.terminalCount === 0) continue;
    let hostId = workspace.hostId;
    if (!hostId && workspace.projectId) {
      projects ??= (await host.call("project.list")).projects;
      hostId = projects.find((project) => project.id === workspace.projectId)?.hostId;
    }
    if (hostId !== "local") continue;
    const { agents } = await host.call("agents.list", { workspaceId: workspace.id });
    for (const row of agents) {
      if (!row.agent || !row.sessionId) continue;
      const { agent, sessionId, state, stateStartedAt } = row;
      sessions.set(JSON.stringify([agent, sessionId]), {
        agent, sessionId, state, stateStartedAt,
        title: row.task?.title || row.title || "",
        workspace: workspace.name,
      });
    }
  }
  return [...sessions.values()];
}

export default function activate(orca) {
  const dir = join(homedir(), contract.directory);
  const path = join(dir, contract.file);

  async function publish(run) {
    if (!run || run !== active || run.stopping || run.busy) return;
    run.busy = true;
    const tmp = join(dir, randomUUID());
    try {
      const rows = await snapshot(orca.host);
      if (run !== active || run.stopping) return;
      const json = JSON.stringify({ at: Date.now(), rows });
      if (Buffer.byteLength(json) > contract.maxBytes) throw new Error("Too many sessions to share");
      await writeFile(tmp, json, { flag: "wx", mode: 0o600 });
      if (run === active && !run.stopping) {
        run.renaming = rename(tmp, path);
        await run.renaming;
      }
    } finally {
      run.busy = false;
      await rm(tmp, { force: true });
    }
  }

  const refresh = () => active?.timer && publish(active).catch(() => orca.log("ZeroIDE Mobile: session refresh failed"));
  orca.commands.register("start", async () => {
    if (active) return "Already sharing";
    const run = {};
    active = run;
    try {
      await mkdir(dir, { recursive: true, mode: 0o700 });
      const info = await lstat(dir);
      if (!info.isDirectory() || (process.platform !== "win32" && (info.mode & 0o077))) {
        throw new Error("The sharing directory must be private");
      }
      run.path = path;
      await publish(run);
      if (active !== run || run.stopping) return "Sharing stopped";
      run.timer = setInterval(refresh, contract.heartbeatMs);
      return "Sharing local agent sessions with ZeroIDE";
    } catch (error) {
      if (active === run) await deactivate();
      throw error;
    }
  });
  orca.commands.register("stop", async () => {
    await deactivate();
    return "Sharing stopped";
  });
  orca.events.on("agent.status.changed", refresh);
  orca.events.on("workspace.removed", refresh);
}

export async function deactivate() {
  const run = active;
  if (!run) return;
  clearInterval(run.timer);
  // A rename already submitted to the filesystem can still complete after
  // stop. Let that commit finish first. Never wait on an Orca host call.
  run.stopping ??= (async () => {
    try {
      await run.renaming?.catch(() => {});
      if (run.path) await rm(run.path, { force: true });
    } finally {
      active = undefined;
    }
  })();
  await run.stopping;
}
