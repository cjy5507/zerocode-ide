import assert from "node:assert/strict";
import { mkdtemp, readFile, rm, stat } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import activate, { deactivate, snapshot } from "../orca/main.mjs";

const agent = {
  agent: "codex", sessionId: "fixture-session", terminalId: "not-exported",
  title: "first", task: { title: "Review work" }, state: "working", stateStartedAt: 42,
};

const host = {
  async call(method, params) {
    if (method === "workspace.list") return {
      workspaces: [{ id: "local", name: "work", hostId: "local" }, { id: "remote", hostId: "ssh:remote" }],
    };
    assert.equal(method, "agents.list");
    assert.equal(params.workspaceId, "local");
    return { agents: [agent, agent, { ...agent, sessionId: null }] };
  },
};

test("exports only unique local agents with a session and no terminal handle", async () => {
  assert.deepEqual(await snapshot(host), [{
    agent: "codex", sessionId: "fixture-session", state: "working", stateStartedAt: 42,
    title: "Review work", workspace: "work",
  }]);
});

test("a folder without a host needs a local project before any agents may be read", async () => {
  const calls = [];
  const rows = await snapshot({ async call(method, params) {
    if (method === "workspace.list") return { workspaces: [
      { id: "folder", name: "work", projectId: "here" }, { id: "unknown" }, { id: "remote", projectId: "there" },
    ] };
    if (method === "project.list") return { projects: [
      { id: "here", hostId: "local" }, { id: "there", hostId: "ssh:remote" },
    ] };
    calls.push(params.workspaceId);
    return { agents: [agent] };
  } });
  assert.equal(rows.length, 1);
  assert.deepEqual(calls, ["folder"]);
});

test("a worker event cannot turn sharing on, and stop removes its private snapshot", async () => {
  const contract = JSON.parse(await readFile(new URL("../orca/contract.json", import.meta.url)));
  const home = await mkdtemp(join(tmpdir(), "mobile-"));
  const variable = process.platform === "win32" ? "USERPROFILE" : "HOME";
  const original = process.env[variable];
  process.env[variable] = home;
  try {
    const path = join(home, contract.directory, contract.file);
    const commands = new Map();
    const events = new Map();
    const source = { ...host };
    activate({ host: source, commands: { register: commands.set.bind(commands) }, events: { on: events.set.bind(events) } });
    await events.get("agent.status.changed")();
    await assert.rejects(stat(path), { code: "ENOENT" });
    await commands.get("start")();
    assert.deepEqual(JSON.parse(await readFile(path)).rows, await snapshot(host));
    if (process.platform !== "win32") assert.equal((await stat(path)).mode & 0o777, 0o600);
    let resume;
    source.call = (method, params) => new Promise((resolve) => {
      resume = () => resolve(host.call(method, params));
    });
    const answer = events.get("agent.status.changed")();
    await commands.get("stop")();
    source.call = host.call;
    resume();
    await answer;
    await assert.rejects(stat(path), { code: "ENOENT" });
  } finally {
    await deactivate();
    if (original == null) delete process.env[variable];
    else process.env[variable] = original;
    await rm(home, { recursive: true, force: true });
  }
});
