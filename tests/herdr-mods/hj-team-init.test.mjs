import assert from "node:assert/strict";
import test from "node:test";
import declaration from "../../herdr/hj-team/settings.js";

const [action] = declaration.init;
const project = { root: "/repo/main", cwd: "/repo/worktree/with spaces" };

test("Team Init Action lists only existing overrides from one CLI call", async () => {
  const calls = [];
  const io = {
    async exec(...args) {
      calls.push(args);
      return { code: 0, stdout: JSON.stringify({ projectRoot: "/repo/worktree", presets: [
        { id: "missing", name: "Uninitialized", globalVersion: 3, overlay: { state: "none", baseVersion: null, outdated: false } },
        { id: "docs", name: "Docs only", globalVersion: 3, overlay: { state: "docs", baseVersion: null, outdated: true } },
        { id: "old", name: "Needs update", globalVersion: 3, overlay: { state: "config", baseVersion: 2, outdated: true } },
        { id: "current", name: "Ready", globalVersion: 3, overlay: { state: "config", baseVersion: 3, outdated: false } },
      ] }) };
    },
    readTextFile: () => assert.fail("the CLI owns overlay discovery and versioning"),
  };
  assert.equal(declaration.init.length, 1);
  assert.deepEqual(await action.targets(io, project), [
    { id: "docs", label: "Docs only", state: "stale" },
    { id: "old", label: "Needs update", state: "stale" },
    { id: "current", label: "Ready", state: "done" },
  ]);
  assert.deepEqual(calls, [["hc-team", ["preset", "list", "--cwd", project.cwd, "--json"], { timeout: 8_000 }]]);
});

test("Team Init Action updates a stale override and has nothing to run otherwise", () => {
  const target = (state) => ({ id: "web-feature-squad", label: "Web feature", state });
  assert.deepEqual(action.command(target("stale"), project), {
    cmd: "hc-team", args: ["update-project", "web-feature-squad", "--cwd", project.cwd], timeout: 8_000,
  });
  assert.throws(() => action.command(target("done"), project), /already up to date/);
});

test("Team Init Action reports CLI failures and doesn't mark a broken overlay ready", async () => {
  const run = (exec) => action.targets({ exec }, project);
  await assert.rejects(run(async () => { throw new Error("cannot start hc-team"); }), /cannot start hc-team/);
  await assert.rejects(run(async () => ({ code: 2, stderr: "invalid config\n" })), { message: "invalid config" });
  await assert.rejects(run(async () => ({ code: 1, stdout: '{"error":{"message":"unknown preset directory"}}', stderr: "" })),
    { message: "unknown preset directory" });
  await assert.rejects(run(async () => ({ code: 1, stderr: "" })), /hc-team preset list exited 1/);
  await assert.rejects(run(async () => ({ code: 0, stdout: "{}" })), /did not return a presets array/);
  const presets = [{ id: "broken", name: "Broken", overlay: { state: "broken", error: { message: "invalid overlay JSON" } } }];
  await assert.rejects(run(async () => ({ code: 0, stdout: JSON.stringify({ presets }) })), /invalid overlay JSON/);
});

test("Team Init Action reports success-response errors even when other presets loaded", async () => {
  const valid = { id: "ready", name: "Ready", overlay: { state: "config", outdated: false } };
  const errors = [{ id: "broken", message: "Invalid preset" }, { id: "_routes", message: "Invalid route table" }];
  for (const presets of [[], [valid]]) {
    const io = { exec: async () => ({ code: 0, stdout: JSON.stringify({ presets, errors }) }) };
    await assert.rejects(action.targets(io, project), { message: "broken: Invalid preset\n_routes: Invalid route table" });
  }
});

test("Team Init Action asks the agent to use guarded overlay commands only", () => {
  const prompt = action.agent({ id: "web-feature-squad", label: "Web feature", state: "stale" }, project);
  assert.ok(prompt.includes(JSON.stringify(project.cwd)));
  assert.match(prompt, /overlay show .* --cwd .* --json/);
  assert.match(prompt, /overlay save .* --merged --stdin --expected-global-sha/);
  assert.match(prompt, /--update --expected-sha/);
  assert.match(prompt, /only the settings this project still needs to differ from the global preset/);
  assert.match(prompt, /hc-team update-project <id> --cwd <cwd>/);
  assert.match(prompt, /Do not edit files directly or change the global preset/);
});
