import assert from "node:assert/strict";
import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";

const ok = stdout => ({ code: 0, stdout, stderr: "" });
const history = [{ role: "user", content: "continue", timestamp: 1 }];

// The extension reads HOME at import time and HC_TERMINAL_ID at registration.
// Isolate both, including Pi's on-disk notice marker, from the running terminal.
async function harness(t, terminal = "solo-1") {
  const home = mkdtempSync(join(tmpdir(), "pi-decision-"));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const dir = join(home, ".local/state/herdr/agent-notices");
  const handlers = new Map(), calls = [];
  const h = {
    dir, handlers, calls, ctx: { cwd: home },
    hook: () => ok(" Ask in Herdr.\nUnapplied: H1 \n"),
    brief: () => ok(""),
    async emit(type, event = {}) { return handlers.get(type)?.({ type, ...event }, h.ctx); },
    async request() { return (await h.emit("context", { messages: history }))?.messages ?? history; },
    async start(reason) { await h.emit("session_start", { reason }); },
    hookCalls() { return calls.filter(call => call.args[0] === "human"); },
  };
  const vars = { HOME: home, HC_TERMINAL_ID: terminal, HJ_TEAM_RUN_ID: "", HJ_TEAM_ROLE: "" };
  const saved = Object.keys(vars).map(key => [key, process.env[key]]);
  try {
    Object.assign(process.env, vars);
    assert.equal(homedir(), home, "never register notice markers under the real HOME");
    const { default: register } = await import(`../extensions/hj-team-po.ts?home=${encodeURIComponent(home)}`);
    register({
      on(type, callback) { assert.ok(!handlers.has(type)); handlers.set(type, callback); },
      async exec(bin, args, options) {
        calls.push({ bin, args, options });
        return args[0] === "po-brief" ? h.brief() : h.hook();
      },
    });
  } finally {
    for (const [key, value] of saved) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  }
  return h;
}

test("Pi restores a standalone Herdr session once per lifecycle, not per prompt or model turn", async t => {
  const h = await harness(t);
  assert.ok(!h.handlers.has("tool_call") && !h.handlers.has("tool_result"));
  assert.ok(!h.handlers.has("session_switch"), "Pi 1.10 emits session_start on the replacement runtime");
  for (const [index, reason] of ["startup", "resume", "new", "fork", "reload"].entries()) {
    h.ctx = { cwd: join(h.dir, reason) };
    h.hook = () => ok(` Ask in Herdr.\nUnapplied: ${reason} \n`);
    await h.start(reason);
    for (let prompt = 0; prompt < 2; prompt++) {
      await h.emit("before_agent_start", { systemPromptOptions: { sections: {} } });
      for (let turn = 0; turn < 2; turn++) {
        const messages = await h.request();
        assert.equal(messages.length, 2);
        assert.equal(messages[0].role, "custom");
        assert.equal(messages[0].display, false);
        assert.equal(messages[0].content, `Ask in Herdr.\nUnapplied: ${reason}`);
        assert.deepEqual(messages.slice(1), history);
      }
    }
    assert.equal(h.hookCalls().length, index + 1);
    const { bin, args, options } = h.hookCalls().at(-1);
    assert.equal(bin, "hj-team");
    assert.deepEqual(args, ["human", "hook", "--hook", "plain"]);
    assert.equal(options.cwd, h.ctx.cwd);
    assert.ok(options.timeout > 0 && options.timeout <= 10000);
    assert.ok(!("env" in options || "stdin" in options));
  }
});

test("successful compaction refreshes before automatic continuation without another prompt", async t => {
  const h = await harness(t);
  await h.start("startup");
  assert.match((await h.request())[0].content, /H1/);
  for (const reason of ["threshold", "overflow", "manual"]) {
    h.hook = () => ok(reason);
    await h.emit("session_compact_failed", { reason });
    assert.notEqual((await h.request())[0].content, reason);
    await h.emit("session_compact", { reason, willRetry: reason === "overflow" });
    assert.equal((await h.request())[0].content, reason);
  }
  h.hook = () => ok("");
  await h.emit("session_tree");
  assert.deepEqual(await h.request(), history);
  assert.equal(h.hookCalls().length, 5);
});

test("a failed hook never leaks partial output or the previous snapshot and retries only after invalidation", async t => {
  const h = await harness(t);
  await h.start("startup");
  assert.match((await h.request())[0].content, /H1/);
  for (const error of [{ code: 1 }, { killed: true }, { truncated: true }, null]) {
    h.hook = () => {
      if (!error) throw new Error("ENOENT");
      return { ...ok("partial"), ...error };
    };
    await h.emit("session_compact");
    assert.deepEqual(await h.request(), history);
    assert.deepEqual(await h.request(), history);
  }
  assert.equal(h.hookCalls().length, 5);
  h.hook = () => ok("H2");
  await h.start("resume");
  assert.equal((await h.request())[0].content, "H2");
});

test("concurrent contexts share one read but neither an old branch nor a later handler can pollute it", async t => {
  const h = await harness(t);
  const oldBranch = Promise.withResolvers();
  h.hook = () => oldBranch.promise;
  await h.start("resume");
  const first = h.request(), duplicate = h.request();
  assert.equal(h.hookCalls().length, 1);
  h.hook = () => ok("new branch");
  await h.emit("session_tree");
  const fresh = await h.request();
  oldBranch.resolve(ok("stale"));
  assert.deepEqual(await first, history);
  assert.deepEqual(await duplicate, history);
  fresh[0].content = "changed by a later context handler";
  assert.equal((await h.request())[0].content, "new branch");
  assert.equal(h.hookCalls().length, 2);
});

test("PO brief caching and one-shot file notices remain independent of decision recovery", async t => {
  const h = await harness(t);
  const queue = join(h.dir, "solo-1.jsonl");
  assert.ok(existsSync(join(h.dir, ".hooked/solo-1")));
  h.hook = () => { throw new Error("offline"); };
  h.brief = () => ok("PO anchor");
  await h.start("startup");
  writeFileSync(queue, '{"text":"latest"}\n');
  const sections = { other: "preserve" };
  await h.emit("before_agent_start", { systemPromptOptions: { sections } });
  assert.deepEqual(sections, { other: "preserve", hj_team_po: "PO anchor", herdr_notices: "latest" });
  assert.ok(!existsSync(queue));
  assert.deepEqual(await h.request(), history);
  const plain = await h.emit("before_agent_start", { systemPrompt: "base" });
  assert.equal(plain.systemPrompt, "base\n\nPO anchor");
  assert.equal(h.calls.filter(c => c.args[0] === "po-brief").length, 1);
  h.hook = () => ok("unapplied");
  h.brief = () => { throw new Error("offline"); };
  await h.emit("session_compact");
  assert.equal(await h.emit("before_agent_start", { systemPrompt: "base" }), undefined);
  assert.equal((await h.request())[0].content, "unapplied");
});

test("outside Herdr or with an unsafe terminal ID Pi neither registers hooks nor creates markers", async t => {
  for (const terminal of ["", "../other", "name with spaces"]) {
    const h = await harness(t, terminal);
    assert.equal(h.handlers.size, 0);
    assert.equal(h.calls.length, 0);
    assert.ok(!existsSync(h.dir));
  }
});
