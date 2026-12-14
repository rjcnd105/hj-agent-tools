import assert from "node:assert/strict";
import test from "node:test";
import { createModConfig, expandHome, normalizeDir } from "../../herdr/lib/mod-config.js";

test("expandHome and normalizeDir handle ~, relative paths, and trailing slashes", () => {
  assert.equal(expandHome("~", "/Users/hj"), "/Users/hj");
  assert.equal(expandHome("~/custom/mod", "/Users/hj"), "/Users/hj/custom/mod");
  assert.equal(normalizeDir("  ~/custom/mod///  ", "/Users/hj", "/fallback"), "/Users/hj/custom/mod");
  assert.equal(normalizeDir("./presets/", "/Users/hj", "/fallback"), "/Users/hj/presets");
  assert.equal(normalizeDir("   ", "/Users/hj", "/fallback"), "/fallback");
  assert.equal(normalizeDir("/", "/Users/hj", "/fallback"), "/");
});

test("createModConfig resolves env overrides in priority order and skips exec while checking()", async () => {
  let execCount = 0;
  const env = { PRIMARY_ENV: "   ", FALLBACK_ENV: "~/override/team/" };
  const exec = async (_cmd, [name]) => {
    execCount++;
    const value = env[name];
    return value !== undefined ? { code: 0, stdout: `${value}\n`, stderr: "" } : { code: 1, stdout: "", stderr: "" };
  };
  let isChecking = true;
  const cfg = createModConfig({
    mod: "hj-team",
    envVars: ["PRIMARY_ENV", "FALLBACK_ENV"],
    file: "_config.json",
    defaults: { visiblePresetRows: 3 },
    home: () => "/Users/hj",
    exec,
    readTextFile: async () => null,
    checking: () => isChecking,
  });

  assert.equal(await cfg.resolveDir(), "/Users/hj/.herdr/hj-team");
  assert.equal(execCount, 0);

  isChecking = false;
  assert.equal(await cfg.resolveDir(), "/Users/hj/override/team");
  assert.equal(await cfg.resolvePath(), "/Users/hj/override/team/_config.json");
  const countAfterResolve = execCount;
  assert.equal(await cfg.resolveDir(), "/Users/hj/override/team");
  assert.equal(execCount, countAfterResolve);
});

test("createModConfig falls back to ~/.herdr/<mod>, validates JSON, and isolates errors in loadSafe", async () => {
  const files = {
    "/Users/hj/.herdr/hj-pane/config.json": JSON.stringify({ colors: { dark: { rest: "#112233" } } }),
  };
  const cfg = createModConfig({
    mod: "hj-pane",
    envVars: ["HERDR_MOD_HJ_PANE_DIR"],
    defaults: { colors: { dark: { rest: "#33435a" } } },
    validate: (parsed, defaults) => ({
      colors: { dark: { rest: parsed?.colors?.dark?.rest ?? defaults.colors.dark.rest } },
    }),
    home: () => "/Users/hj",
    exec: async () => ({ code: 1, stdout: "", stderr: "" }),
    readTextFile: async (path) => files[path] ?? null,
    checking: () => false,
  });

  const loaded = await cfg.load();
  assert.equal(loaded.dir, "/Users/hj/.herdr/hj-pane");
  assert.equal(loaded.exists, true);
  assert.equal(loaded.config.colors.dark.rest, "#112233");

  files["/Users/hj/.herdr/hj-pane/config.json"] = "{ invalid json";
  await assert.rejects(() => cfg.load());
  const safe = await cfg.loadSafe();
  assert.equal(safe.exists, false);
  assert.equal(safe.config.colors.dark.rest, "#33435a");
  assert.ok(safe.error);
});

test("declaration owns path, defaults and parsing; broken settings reach loadSafe unchanged", async () => {
  const error = new Error("Expected editors array");
  const decl = { mod: "example", envVars: ["EXAMPLE_DIR"], file: "editors.json", enable: true, fields: [
    { key: "editors", type: "custom", default: [], parse: (value) => {
      if (!Array.isArray(value)) throw error;
      return value;
    } },
  ] };
  let raw = null;
  const path = "/home/agent/example/editors.json";
  const cfg = createModConfig({ settings: decl, mod: "ignored", file: "ignored.json", defaults: { ignored: true },
    validate: () => assert.fail("legacy validator ran"), home: () => "/home/agent",
    exec: async (_cmd, args) => { assert.deepEqual(args, ["EXAMPLE_DIR"]); return { code: 0, stdout: "~/example\n" }; },
    readTextFile: async (file) => { assert.equal(file, path); return raw; },
  });
  assert.equal(await cfg.resolvePath(), path);
  assert.deepEqual((await cfg.load()).config, { enabled: true, editors: [] });
  raw = '{"enabled":false,"editors":["Zed"],"unknown":true}';
  assert.deepEqual(await cfg.load(), { dir: "/home/agent/example", path, raw,
    config: { enabled: false, editors: ["Zed"] }, exists: true });
  raw = "{}";
  await assert.rejects(cfg.load(), (caught) => caught === error);
  const safe = await cfg.loadSafe();
  assert.equal(safe.error, error);
  assert.deepEqual(safe.config, { enabled: true, editors: [] });
  raw = "[]";
  await assert.rejects(cfg.load(), /isn't a JSON object/);
});

const global = { scope: "global" };

function writable(raw = null) {
  const path = "/home/agent/.herdr/sample/config.json";
  const writes = [], commands = [];
  const io = {
    home: () => "/home/agent",
    exec: async (cmd, args) => { commands.push([cmd, args]); return { code: 0 }; },
    readTextFile: async (file) => { assert.equal(file, path); return raw; },
    writeTextFile: async (file, text, expected) => {
      assert.equal(file, path);
      writes.push({ text, expected });
      await io.concurrent?.(writes.length);
      if (raw !== expected) throw new Error("CAS snapshot changed");
      raw = text;
    },
  };
  const cfg = createModConfig({ mod: "sample", ...io });
  return { cfg, io, writes, commands, get raw() { return raw; }, set raw(value) { raw = value; } };
}

test("global save creates the file, preserves null, and resetting its last key leaves an empty object", async () => {
  const file = writable();
  await file.cfg.save({ "nested.path": null }, global);
  assert.deepEqual(JSON.parse(file.raw), { nested: { path: null } });
  assert.equal(file.writes[0].expected, null);
  assert.deepEqual(file.commands, [["/bin/mkdir", ["-p", "/home/agent/.herdr/sample"]]]);
  await file.cfg.save({ "nested.path": undefined }, global);
  assert.equal(file.raw, "{}\n");
  assert.equal(file.commands.length, 1);
});

test("CAS retries over external changes and preserves unfamiliar keys at every level", async () => {
  const file = writable('{"other":2,"colors":{"dark":{"text":"old"}}}');
  const external = '{"other":2,"future":3,"colors":{"dark":{"text":"ext","future":4}}}';
  file.io.concurrent = (attempt) => { if (attempt === 1) file.raw = external; };
  await file.cfg.save({ "colors.dark.text": "new", name: "settings" }, global);
  assert.equal(file.writes.length, 2);
  assert.equal(file.writes[1].expected, external);
  assert.deepEqual(JSON.parse(file.raw), { other: 2, future: 3, colors: { dark: { text: "new", future: 4 } }, name: "settings" });
});

test("global save serializes callers and a rejected write does not poison the queue", async () => {
  const file = writable("{}");
  let started, resume;
  const firstAttempt = new Promise((go) => { started = go; });
  const gate = new Promise((go) => { resume = go; });
  file.io.concurrent = async (attempt) => {
    if (attempt === 1) { started(); await gate; }
    if (attempt <= 2) file.raw = JSON.stringify({ external: attempt });
  };
  const first = assert.rejects(file.cfg.save({ failed: true }, global), /CAS snapshot changed/);
  const second = file.cfg.save({ kept: true }, global);
  await firstAttempt;
  assert.equal(file.writes.length, 1);
  resume();
  await Promise.all([first, second]);
  assert.equal(file.writes.length, 3);
  assert.deepEqual(JSON.parse(file.raw), { external: 2, kept: true });
});

test("global save refuses broken or non-object files, other scopes, and check-time side effects", async () => {
  for (const raw of ["", "{ bad", '"text"', "false", "0", "null", "[]"]) {
    const file = writable(raw);
    await assert.rejects(file.cfg.save({ edit: true }, global));
    assert.equal(file.raw, raw);
    assert.deepEqual(file.writes, []);
    assert.deepEqual(file.commands, []);
  }
  const file = writable("{}");
  await assert.rejects(file.cfg.save({ edit: true }, { scope: "project" }), /Unsupported settings scope: project/);
  const checking = createModConfig({ mod: "sample", checking: () => true,
    readTextFile: () => assert.fail("read while checking"), exec: () => assert.fail("exec while checking"),
    writeTextFile: () => assert.fail("write while checking"),
  });
  await checking.save({ edit: true }, global);
  assert.equal(file.raw, "{}");
});

test("createModConfig mount notifies every mounted view on config change and recovers after watch failure", async () => {
  let content = JSON.stringify({ pollMs: 5000 });
  let attempt = 0;
  let retryCb = null;
  let triggerChange = null;
  const notified = [];
  const flush = () => new Promise((resolve) => setImmediate(resolve));
  const makeCx = (id) => ({
    spawn(fn) { fn(makeCx(id)); },
    timer: {
      after(_ms, fn) {
        retryCb = fn;
        return { cancel() { retryCb = null; } };
      },
    },
    notify() { notified.push(id); },
  });
  const watchFolder = () => {
    attempt++;
    if (attempt === 1) return Promise.reject(new Error("ENOENT"));
    const p = new Promise((resolve) => { triggerChange = resolve; });
    p.cancel = () => { triggerChange?.([]); };
    return p;
  };
  const cfg = createModConfig({
    mod: "hj-files",
    envVars: ["HERDR_MOD_HJ_FILES_DIR"],
    defaults: { pollMs: 10000 },
    home: () => "/Users/hj",
    exec: async () => ({ code: 1, stdout: "", stderr: "" }),
    readTextFile: async () => content,
    checking: () => false,
  });

  let latest = null;
  const v1 = { id: "v1" }, v2 = { id: "v2" };
  const opts = { watchFolder, retryMs: 0, onConfig: ({ config }) => { latest = config.pollMs; }, onChange: (_r, cx) => cx.notify() };
  cfg.mount(v1, makeCx("v1"), opts);
  cfg.mount(v2, makeCx("v2"), opts);
  await flush();
  assert.equal(latest, 5000);
  assert.deepEqual(notified, ["v1", "v2"]);

  // The missing folder parks the loop with no timer; render's wake() retries, then v1 closes and
  // v2 takes over; changing the file notifies v2.
  assert.equal(retryCb, null);
  cfg.wake(v1, makeCx("v1"));
  await flush();
  assert.equal(attempt, 2);
  cfg.unmount(v1);
  await flush();
  notified.length = 0;
  content = JSON.stringify({ pollMs: 2500 });
  triggerChange(["config.json"]);
  await flush();
  assert.equal(latest, 2500);
  assert.deepEqual(notified, ["v2"]);
  cfg.unmount(v2);
});

test("createModConfig parks the watch while the mod is hidden and wake() resumes it with a reload", async () => {
  let content = JSON.stringify({ pollMs: 5000 });
  let shown = false, watches = 0, release = null, latest = null;
  const flush = () => new Promise((resolve) => setImmediate(resolve));
  const cx = { spawn(fn) { fn(cx); }, timer: { after() { throw new Error("no timer while parked"); } }, notify() {} };
  const watchFolder = () => {
    watches++;
    const p = new Promise((resolve) => { release = resolve; });
    p.cancel = () => release([]);
    return p;
  };
  const cfg = createModConfig({
    mod: "hj-files",
    envVars: [],
    defaults: { pollMs: 10000 },
    home: () => "/Users/hj",
    exec: async () => ({ code: 1, stdout: "", stderr: "" }),
    readTextFile: async () => content,
    checking: () => false,
  });
  const view = {};
  cfg.mount(view, cx, { watchFolder, shown: () => shown, onConfig: ({ config }) => { latest = config.pollMs; } });
  await flush();
  assert.equal(latest, 5000);
  assert.equal(watches, 0);

  content = JSON.stringify({ pollMs: 2500 });
  shown = true;
  cfg.wake(view, cx);
  await flush();
  assert.equal(latest, 2500);
  assert.equal(watches, 1);

  // Hidden again: the next change reloads once and parks instead of watching again.
  shown = false;
  content = JSON.stringify({ pollMs: 1000 });
  release(["config.json"]);
  await flush();
  assert.equal(latest, 1000);
  assert.equal(watches, 1);
  cfg.wake(view, cx);
  await flush();
  assert.equal(watches, 1);
  cfg.unmount(view);
});

test("isCurrent gates work until the context reload finishes, even when file bytes do not change", async () => {
  const flush = () => new Promise((resolve) => setImmediate(resolve));
  let rev = 0, reads = 0, changes = 0, ready = 0;
  const cfg = createModConfig({ mod: "example", home: () => "/home/agent", revision: () => rev,
    readTextFile: async () => { reads++; return "{}"; },
  });
  const cx = { spawn(fn) { void fn(cx); } }, view = {};
  assert.equal(cfg.isCurrent(), false);
  cfg.mount(view, cx, { shown: () => false, onChange: () => changes++, onReady: () => ready++ });
  await flush();
  assert.equal(cfg.isCurrent(), true);
  assert.deepEqual([reads, changes, ready], [1, 1, 0]);
  rev++;
  const update = cfg.sync(cx);
  assert.equal(cfg.isCurrent(), false);
  assert.equal(reads, 1, "checking readiness does not start I/O");
  await update;
  assert.equal(cfg.isCurrent(), true);
  assert.deepEqual([reads, changes, ready], [2, 1, 1]);
  await cfg.sync(cx);
  assert.deepEqual([reads, changes, ready], [2, 1, 1]);
  cfg.unmount(view);
});

test("revision-only sync shares its snapshot with unmounted callers and can explicitly reload hand edits", async () => {
  let raw = "{}", readCount = 0, rev = 0, jobs = 0;
  const cfg = createModConfig({ settings: { mod: "example", fields: [{ key: "entries", type: "custom", default: [] }] },
    home: () => "/home/agent", readTextFile: async () => { readCount++; return raw; }, revision: () => rev,
    exec: () => assert.fail("there is no Project or environment path to resolve"), onLoadError() {},
  });
  const cx = { spawn(fn) { jobs++; void fn(cx); } };
  const first = cfg.sync(cx);
  const same = cfg.sync(cx);
  assert.equal(readCount, 0);
  assert.equal(jobs, 1);
  assert.strictEqual(await first, await same);
  assert.strictEqual(await cfg.sync(cx), await first);
  assert.equal(readCount, 1);

  raw = '{"entries":["example"]}';
  assert.deepEqual((await cfg.sync(cx, { force: true })).config, { entries: ["example"] });
  assert.equal(readCount, 2);
  raw = "null";
  rev++;
  assert.equal((await cfg.sync(cx)).error.code, "INVALID_SETTINGS_JSON");
  assert.equal(readCount, 3);
});

test("a first broken settings file publishes defaults once, then notifies again on repair", async () => {
  const flush = () => new Promise((resolve) => setImmediate(resolve));
  for (const invalid of ["{ invalid", "null"]) {
    let raw = invalid, signal;
    const configs = [], changed = [], folderChanges = [];
    const cfg = createModConfig({ settings: { mod: "example", enable: true, fields: [] }, home: () => "/home/agent",
      readTextFile: async () => raw, onLoadError() {},
    });
    const view = {}, cx = { spawn(fn) { void fn(cx); } };
    cfg.mount(view, cx, {
      watchFolder: () => {
        const pending = new Promise((resolve) => { signal = resolve; });
        pending.cancel = () => signal([]);
        return pending;
      },
      onConfig: (result) => configs.push(result),
      onChange: (result, owner) => { assert.equal(owner, cx); changed.push(result); },
      onFolderChange: (result, owner) => { assert.equal(owner, cx); folderChanges.push(result); },
    });
    await flush();
    assert.equal(configs.length, 1);
    assert.deepEqual(configs[0].config, { enabled: true });
    assert.ok(configs[0].error);
    assert.deepEqual(changed, configs);
    assert.deepEqual(folderChanges, []);

    signal(["config.json"]);
    await flush();
    assert.equal(configs.length, 1);
    assert.equal(changed.length, 1);
    assert.equal(folderChanges.length, 1, "folder events are not deduped by settings bytes");

    raw = "{}";
    signal(["config.json"]);
    await flush();
    assert.equal(configs.length, 2);
    assert.deepEqual(configs[1].config, { enabled: true });
    assert.equal(configs[1].error, undefined);
    assert.deepEqual(changed, configs);
    assert.equal(folderChanges.length, 2);
    cfg.unmount(view);
  }
});

test("sync recovers when a prior requested load never completed (prevents permanent blank isCurrent() === false)", async () => {
  const flush = () => new Promise((resolve) => setImmediate(resolve));
  let rev = 0, reads = 0, ready = 0;
  const cfg = createModConfig({
    mod: "example",
    home: () => "/home/agent",
    revision: () => rev,
    readTextFile: async () => { reads++; return "{}"; },
  });
  // First spawn drops its callback (simulating a closed/recreated GPUI view whose spawn never runs).
  const droppedCx = { spawn() {} };
  const liveCx = { spawn(fn) { void fn(liveCx); } };
  const view = {};
  cfg.mount(view, droppedCx, { shown: () => false, onReady: () => ready++ });
  await flush();
  assert.equal(cfg.isCurrent(), false);
  assert.equal(reads, 0);

  // Subsequent wake/sync on the same context must not get stuck because requested already matches contextNow().
  cfg.wake(view, liveCx);
  await flush();
  assert.equal(cfg.isCurrent(), true);
  assert.equal(reads, 1);
  cfg.unmount(view);
});

test("sync recovers when a scheduled spawn is cancelled (task.is_done()) or dropped", async () => {
  const flush = () => new Promise((resolve) => setImmediate(resolve));
  let rev = 0, reads = 0, ready = 0;
  const cfg = createModConfig({
    mod: "example",
    home: () => "/home/agent",
    revision: () => rev,
    readTextFile: async () => { reads++; return "{}"; },
  });
  let cancelled = false;
  const cancelledTask = { cancel() { cancelled = true; }, is_done: () => cancelled };
  const liveCx = { spawn(fn) { void fn(liveCx); return { cancel() {}, is_done: () => false }; } };
  const view = {};
  // Keep watchFolder active (parked === 0) so wake() takes the sync() path just like visible panels.
  cfg.mount(view, liveCx, {
    shown: () => true,
    watchFolder: () => { const p = new Promise(() => {}); p.cancel = () => {}; return p; },
    onReady: () => ready++,
  });
  await flush();
  assert.equal(cfg.isCurrent(), true);
  assert.equal(reads, 1);

  // Move to a new revision whose sync spawn is cancelled before running (Herdr leaves cancelled tasks pending forever).
  rev++;
  const deadCx = { spawn() { cancelled = true; return cancelledTask; } };
  cfg.sync(deadCx);
  await flush();
  assert.equal(cfg.isCurrent(), false);
  assert.equal(reads, 1);

  // Next wake/sync must detect task.is_done() and immediately recover instead of staying permanently stuck.
  cfg.wake(view, liveCx);
  await flush();
  assert.equal(cfg.isCurrent(), true);
  assert.equal(reads, 2);
  assert.equal(ready, 1);
  cfg.unmount(view);
});

test("reload supersedes a hung or cancelled readSnapshot and discards its late result", async (t) => {
  const flush = () => new Promise((resolve) => setImmediate(resolve));
  let now = 1_800_000_000_000;
  t.mock.method(Date, "now", () => now);
  let cwd = "/repo-a", releaseHung;
  const hungRead = new Promise((resolve) => { releaseHung = resolve; });
  const configs = [];
  const cfg = createModConfig({
    settings: { mod: "example", enable: true, fields: [{ key: "n", type: "int", default: 1 }] },
    home: () => "/home/agent",
    where: () => ({ machine: cwd === "/hung" ? "remote" : null, cwd }),
    exec: async (_cmd, args, opts) => {
      if (args[2] === "-c") return { code: 0, stdout: [args[1], opts?.on ? "/remote/home" : "", "0"].join("\0") };
      return { code: 0, stdout: "" };
    },
    readTextFile: async (path, opts) => {
      if (path.startsWith("/home/agent/")) return "{}";
      if (opts?.on === "remote") return hungRead;
      return path.startsWith("/repo-b/") ? '{"n":2}' : '{"n":1}';
    },
    onLoadError() {},
  });
  const liveCx = { spawn(fn) { void fn(liveCx); return { cancel() {}, is_done: () => false }; } };
  const view = {};
  cfg.mount(view, liveCx, {
    shown: () => false,
    onConfig: ({ config }) => configs.push(config.n),
  });
  await flush();
  assert.equal(cfg.isCurrent(), true);
  assert.deepEqual(configs, [1]);

  // Visiting a remote whose readTextFile hangs forever must not permanently brick subsequent spaces.
  cwd = "/hung";
  cfg.wake(view, liveCx);
  await flush();
  assert.equal(cfg.isCurrent(), false);

  // User switches away to /repo-b and a couple seconds pass; wake supersedes the abandoned remote load.
  cwd = "/repo-b";
  now += 2500;
  cfg.wake(view, liveCx);
  await flush();
  assert.equal(cfg.isCurrent(), true);
  assert.deepEqual(configs, [1, 2]);

  // Even if the abandoned remote read eventually resolves with different bytes, it cannot clobber /repo-b.
  releaseHung('{"n":99}');
  await flush();
  assert.equal(cfg.isCurrent(), true);
  assert.deepEqual(configs, [1, 2]);
  cfg.unmount(view);
});

test("unmounting a view that owned a cancelled reload recovers immediately for surviving views", async () => {
  const flush = () => new Promise((resolve) => setImmediate(resolve));
  let rev = 0, reads = 0;
  let dialogReads = 0;
  const never = new Promise(() => {});
  const cfg = createModConfig({
    mod: "example",
    home: () => "/home/agent",
    revision: () => rev,
    readTextFile: async () => {
      reads++;
      if (rev === 1 && dialogReads++ === 0) return never;
      return "{}";
    },
  });
  const panelCx = { spawn(fn) { void fn(panelCx); return { cancel() {}, is_done: () => false }; } };
  const dialogTask = { done: false, cancel() { this.done = true; }, is_done() { return this.done; } };
  const dialogCx = { spawn(fn) { void fn(dialogCx); return dialogTask; } };
  const panelView = { name: "panel" }, dialogView = { name: "dialog" };
  let panelReady = 0;
  cfg.mount(panelView, panelCx, { shown: () => false, onReady: () => panelReady++ });
  await flush();
  assert.equal(cfg.isCurrent(), true);

  cfg.mount(dialogView, dialogCx, { shown: () => false });
  rev = 1;
  // Dialog triggers sync whose readTextFile hangs when the dialog closes and cancels its tasks.
  cfg.wake(dialogView, dialogCx);
  await flush();
  assert.equal(cfg.isCurrent(), false);

  // Closing the dialog unmounts it and marks its task cancelled.
  dialogTask.done = true;
  cfg.unmount(dialogView);
  await flush();
  assert.equal(cfg.isCurrent(), true);
  assert.ok(panelReady >= 1);
  assert.equal(reads, 3);
  cfg.unmount(panelView);
});

test("one throwing view callback does not block sibling views, and sibling views wake on their own task", async () => {
  const flush = () => new Promise((resolve) => setImmediate(resolve));
  let rev = 0;
  let release;
  const gate = new Promise((resolve) => { release = resolve; });
  const cfg = createModConfig({
    mod: "example",
    home: () => "/home/agent",
    revision: () => rev,
    readTextFile: async () => (rev === 1 ? gate : "{}"),
  });
  const ownNotifies = [];
  const makeCx = (name) => {
    const cx = {
      name,
      spawn(fn) { void fn(cx); return { cancel() {}, is_done: () => false }; },
      notify() { ownNotifies.push(name); },
    };
    return cx;
  };
  const cxA = makeCx("A"), cxB = makeCx("B");
  const viewA = { name: "A" }, viewB = { name: "B" };
  cfg.mount(viewB, cxB, {
    shown: () => false,
    onReady() { throw new Error("stale B"); },
  });
  cfg.mount(viewA, cxA, {
    shown: () => false,
    onReady(_r, cx) { cx.notify(); },
  });
  await flush();

  rev = 1;
  // View B owns the reload; while it is in flight, View A renders and calls wake().
  cfg.wake(viewB, cxB);
  await flush();
  cfg.wake(viewA, cxA);
  release("{}");
  await flush();
  assert.equal(cfg.isCurrent(), true);
  assert.ok(ownNotifies.includes("A"), "surviving view A still receives its own notify even if view B throws");
  cfg.unmount(viewA);
  cfg.unmount(viewB);
});

test("wake restarts a watcher whose task died without parking", async () => {
  const flush = () => new Promise((resolve) => setImmediate(resolve));
  let reads = 0, watchCalls = 0;
  const cfg = createModConfig({
    mod: "example",
    home: () => "/home/agent",
    readTextFile: async () => { reads++; return "{}"; },
  });
  const firstTask = { done: false, cancel() { this.done = true; }, is_done() { return this.done; } };
  let spawns = 0;
  const cx = {
    spawn(fn) {
      spawns++;
      if (spawns === 1) {
        // Simulates a watcher task cancelled by Herdr while awaiting watchFolder (never reaches park line).
        void fn(cx);
        return firstTask;
      }
      void fn(cx);
      return { cancel() {}, is_done: () => false };
    },
  };
  const view = {};
  cfg.mount(view, cx, {
    shown: () => true,
    watchFolder: () => {
      watchCalls++;
      const p = new Promise(() => {});
      p.cancel = () => {};
      return p;
    },
  });
  await flush();
  assert.equal(watchCalls, 1);

  firstTask.done = true;
  cfg.wake(view, cx);
  await flush();
  assert.equal(watchCalls, 2, "cancelled watcher task must be restarted by wake()");
  assert.equal(reads, 2);
  cfg.unmount(view);
});
