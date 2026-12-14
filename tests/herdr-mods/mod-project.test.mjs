import assert from "node:assert/strict";
import test from "node:test";
import { createModConfig, ensureProjectIgnore, INVALID_SETTINGS_JSON } from "../../herdr/lib/mod-config.js";
import { projectLocation, projectOf } from "../../herdr/lib/mod-project.js";

const home = "/home/user", root = "/code/repo", worktree = "/worktrees/one", second = "/code/second";
const globalPath = `${home}/.herdr/sample/config.json`;
const settingsPath = (dir) => `${dir}/.herdr/sample/config.json`;
const ignorePath = `${root}/.herdr/.gitignore`;
const settings = { mod: "sample", enable: true, fields: [
  { key: "count", type: "int", default: 4 },
  { key: "bin", type: "path", default: "/default" },
] };
const projectScope = { scope: "project" };
const flush = () => new Promise((resolve) => setImmediate(resolve));

function harness() {
  const remoteHome = "/home/alice";
  const paths = new Map([[root, root], [worktree, root], [home, home], [remoteHome, remoteHome], [second, second], ["/worktrees/skip", "/code/skip"]]);
  const files = new Map([[globalPath, '{"count":9,"bin":"/local"}']]);
  const commands = [], reads = [], writes = [], tracked = new Set();
  const ok = (stdout = "") => ({ code: 0, stdout, stderr: "" });
  const absent = () => ({ code: 128, stdout: "", stderr: "not found" });
  let where = { cwd: worktree }, rev = 0;
  const io = {
    home: () => home,
    async exec(cmd, args, opts) {
      commands.push({ cmd, args, on: opts?.on });
      if (cmd === "/bin/mkdir") return ok();
      assert.equal(cmd, "git");
      assert.equal(args[0], "-C");
      const cwd = args[1];
      if (opts.on === "offline") throw new Error("unreachable");
      if (args[2] === "-c") {
        const resolved = paths.get(cwd);
        const home = opts.on === "no-home" ? "" : opts.on ? remoteHome : "";
        assert.equal(args[4], "herdr-project-probe");
        assert.equal(args[5], opts.on ? "remote" : "local");
        return resolved ? ok(`${resolved}\0${home}\0${tracked.has(resolved) ? 1 : 0}`) : absent();
      }
      assert.deepEqual(args.slice(2), ["ls-files", "-z", "--", ".herdr"]);
      return ok(tracked.has(cwd) ? ".herdr/sample/config.json\0" : "");
    },
    async readTextFile(path, opts) {
      reads.push({ path, on: opts?.on });
      if (io.read) await io.read(path, opts);
      return files.get(path) ?? null;
    },
    async writeTextFile(path, value, expected) {
      writes.push({ path, value, expected });
      await io.write?.(path, value);
      if ((files.get(path) ?? null) !== expected) throw new Error("stale snapshot");
      files.set(path, value);
    },
  };
  const jobs = [], notifications = [];
  const cx = { spawn(fn) { jobs.push(fn(cx)); } };
  const cfg = createModConfig({ settings, ...io, where: () => where, revision: () => rev,
    onConfig: (result) => notifications.push(result), onLoadError() {},
  });
  return { cfg, cx, jobs, notifications, io, files, commands, reads, writes, tracked,
    move: (cwd, machine = null) => { where = { cwd, machine }; }, bump: () => rev++ };
}

test("focus resolves only the active space's pane or falls back to its folder", () => {
  const spaces = [{ id: "old", folder: "/old" }, { id: "active", active: true, machine: "remote", folder: "/fallback" }];
  assert.deepEqual(projectLocation(spaces, { space: "active", pane: "p1", cwd: worktree }), { machine: "remote", cwd: worktree });
  assert.deepEqual(projectLocation(spaces, { space: "old", pane: "p1", cwd: worktree }), { machine: "remote", cwd: "/fallback" });
  assert.deepEqual(projectLocation(spaces, { space: "active", pane: null, cwd: worktree }), { machine: "remote", cwd: "/fallback" });
  assert.deepEqual(projectLocation([], null), { machine: null, cwd: null });
});

test("main and linked worktrees resolve the same Project; failures cache their Git identity", async () => {
  const h = harness();
  const want = { root, machine: null, tracked: false };
  assert.deepEqual(await projectOf(h.io, { cwd: worktree }), want);
  assert.equal(h.commands.length, 1, "a cold cwd resolves root and tracked state in one exec");
  assert.deepEqual(await projectOf(h.io, { cwd: root }), want);
  assert.equal(h.commands.length, 2, "a different cold cwd still takes one exec");
  const before = h.commands.length;
  assert.deepEqual(await projectOf(h.io, { cwd: worktree }), want);
  assert.equal(h.commands.length - before, 1, "a known cwd only checks the current index");
  assert.equal(await projectOf(h.io, { cwd: "/non-git" }), null);
  const afterFailure = h.commands.length;
  assert.equal(await projectOf(h.io, { cwd: "/non-git" }), null);
  assert.equal(h.commands.length, afterFailure);
  assert.equal(await projectOf(h.io, { cwd: home }), null);
  assert.equal(await projectOf(h.io, { cwd: root, machine: "offline" }), null);
});

test("remote Project gating uses that machine's home, not the local home", async () => {
  const h = harness();
  for (const [cwd, machine] of [["/home/alice", "remote"], [root, "no-home"]]) {
    h.move(cwd, machine);
    assert.equal((await h.cfg.load()).project, undefined);
  }
  assert.deepEqual(h.reads, [{ path: globalPath, on: undefined }, { path: globalPath, on: undefined }]);
  assert.deepEqual(await projectOf(h.io, { cwd: home, machine: "remote" }), { root: home, machine: "remote", tracked: false });
});

test("Project file reads merge eligible fields; tracked, home, and unavailable Projects use Global", async () => {
  const h = harness();
  const path = settingsPath(root);
  h.files.set(path, '{"count":3,"enabled":false,"bin":"/ignored"}');
  let snapshot = await h.cfg.load();
  assert.deepEqual(snapshot.config, { enabled: false, count: 3, bin: "/local" });
  assert.deepEqual(snapshot.project, { root, machine: null, tracked: false,
    dir: `${root}/.herdr/sample`, path, raw: h.files.get(path),
  });

  h.move(worktree, "remote");
  snapshot = await h.cfg.load();
  assert.equal(snapshot.project.machine, "remote");
  assert.deepEqual(h.reads.at(-1), { path, on: "remote" });
  assert.equal(h.commands.at(-1).on, "remote");
  h.io.read = (path, opts) => { if (path !== globalPath && opts?.on) throw new Error("remote lost"); };
  assert.equal((await h.cfg.load()).config.count, 9);

  h.tracked.add(root); // Must stop reading even after this cwd has been cached.
  for (const cwd of [worktree, home, "/non-git"]) {
    h.move(cwd);
    h.reads.length = 0;
    snapshot = await h.cfg.load();
    assert.deepEqual(snapshot.config, { enabled: true, count: 9, bin: "/local" });
    assert.deepEqual(h.reads, [{ path: globalPath, on: undefined }]);
    if (cwd === worktree) assert.equal(snapshot.project.tracked, true);
    else assert.equal(snapshot.project, undefined);
  }
});

test("Project saves are sparse and preserve foreign keys, and establish an idempotent ignore first", async () => {
  const h = harness(), path = settingsPath(root);
  assert.deepEqual(await h.cfg.save({ count: 3 }, projectScope), { count: 3 });
  assert.equal(h.files.get(ignorePath), "*\n");
  assert.deepEqual(h.writes.map(({ path }) => path), [ignorePath, path]);
  assert.deepEqual(await h.cfg.save({ count: undefined }, projectScope), {});
  assert.equal(h.files.get(path), "{}\n");
  assert.equal(h.writes.filter((write) => write.path === ignorePath).length, 1);
  assert.equal(h.files.get(globalPath), '{"count":9,"bin":"/local"}');

  h.files.set(ignorePath, "# existing\n*\n!sample/");
  h.files.set(path, '{"future":{"present":true}}');
  h.move(root);
  assert.deepEqual(await h.cfg.save({ enabled: false }, projectScope), { future: { present: true }, enabled: false });
  assert.equal(h.files.get(ignorePath), "# existing\n*\n!sample/\n*\n");
  const before = h.writes.length;
  await ensureProjectIgnore(h.io, { root, machine: null, tracked: false });
  assert.equal(h.writes.length, before);
});

test("Project writes refuse non-Git, remote, tracked, Global-only and malformed destinations", async () => {
  const h = harness(), path = settingsPath(root);
  await assert.rejects(h.cfg.save({ bin: "/blocked" }, projectScope), /cannot be overridden/);
  h.move(root, "remote");
  await assert.rejects(h.cfg.save({ count: 5 }, projectScope), /read-only/);
  h.move("/non-git");
  await assert.rejects(h.cfg.save({ count: 5 }, projectScope), /No Git Project/);
  h.move(root);
  h.tracked.add(root);
  await assert.rejects(h.cfg.save({ count: 5 }, projectScope), /tracked by Git/);
  await assert.rejects(ensureProjectIgnore(h.io, { root }), /tracked by Git/);
  assert.deepEqual(h.reads, []);
  h.tracked.clear();
  h.files.set(path, "null");
  await assert.rejects(h.cfg.save({ count: 5 }, projectScope), { code: INVALID_SETTINGS_JSON });
  assert.equal(h.files.get(path), "null");
  assert.deepEqual(h.writes, []);
});

test("a queued Project write retains its invocation target and retries fresh content", async () => {
  const h = harness(), path = settingsPath(root);
  const first = h.cfg.save({ count: 1 }, projectScope);
  const original = h.cfg.save({ enabled: false }, projectScope);
  h.move(second);
  const later = h.cfg.save({ count: 2 }, projectScope);
  let changed = false;
  h.io.write = (file) => {
    if (file === path && !changed) {
      changed = true;
      h.files.set(file, '{"unrelated":true}');
    }
  };
  await Promise.all([first, original, later]);
  assert.deepEqual(JSON.parse(h.files.get(path)), { unrelated: true, count: 1, enabled: false });
  assert.deepEqual(JSON.parse(h.files.get(settingsPath(second))), { count: 2 });
});

test("sync starts nothing on unchanged keys and coalesces focus changes without delivering stale reads", async () => {
  const h = harness();
  const path = settingsPath(root);
  h.files.set(path, '{"count":2}');
  h.files.set(settingsPath(second), '{"count":7}');
  let release, entered;
  const gate = new Promise((resolve) => { release = resolve; });
  const inProgress = new Promise((resolve) => { entered = resolve; });
  h.io.read = (file) => { if (file === path) { entered(); return gate; } };
  h.cfg.sync(h.cx);
  h.cfg.sync(h.cx);
  assert.equal(h.jobs.length, 1);
  assert.deepEqual(h.reads, [], "sync defers native IO until after render");
  assert.deepEqual(h.commands, []);
  await inProgress;
  h.move("/worktrees/skip"); h.cfg.sync(h.cx);
  h.move(second); h.cfg.sync(h.cx);
  assert.equal(h.jobs.length, 1);
  release();
  await h.jobs[0];
  assert.deepEqual(h.notifications.map(({ config }) => config.count), [7]);
  assert.equal(h.commands.some(({ args }) => args[1] === "/worktrees/skip"), false);
  assert.deepEqual(h.commands.map(({ args }) => args[1]), [worktree, second], "first focus on each cwd takes one exec");
  const reads = h.reads.length, commands = h.commands.length;
  for (let i = 0; i < 5; i++) h.cfg.sync(h.cx);
  await flush();
  assert.equal(h.reads.length, reads);
  assert.equal(h.commands.length, commands);
  h.bump(); h.cfg.sync(h.cx);
  await h.jobs[1];
  assert.equal(h.reads.length - reads, 2);
  assert.equal(h.commands.length - commands, 1);
  assert.equal(h.notifications.length, 1);

  h.files.delete(settingsPath(second));
  h.bump(); h.cfg.sync(h.cx);
  await h.jobs[2];
  h.move("/non-git"); h.cfg.sync(h.cx);
  await h.jobs[3];
  assert.deepEqual(h.notifications.map(({ config }) => config.count), [7, 9], "absent Project files do not trigger duplicate notifications");
});

test("projectOf recovers from a rejected or hung probe/index check instead of poisoning the cache", async (t) => {
  let now = 1_800_000_000_000;
  t.mock.method(Date, "now", () => now);
  let calls = 0, homeThrows = true;
  const never = new Promise(() => {});
  const io = {
    home: () => {
      if (homeThrows) throw new Error("transient home failure");
      return "/home/user";
    },
    exec: async (_cmd, args) => {
      calls++;
      if (args[2] === "-c") {
        if (args[1] === "/hung-repo" && calls === 1) return never;
        return { code: 0, stdout: [args[1], "", "0"].join("\0") };
      }
      if (args[1] === "/hung-index" && calls === 2) return never;
      return { code: 0, stdout: "" };
    },
  };

  // 1. A hung probe must not trap future callers after the staleness window passes.
  const firstHung = projectOf(io, { cwd: "/hung-repo" });
  void firstHung;
  now += 9_000;
  homeThrows = false;
  assert.deepEqual(await projectOf(io, { cwd: "/hung-repo" }), { root: "/hung-repo", machine: null, tracked: false });

  // 2. A rejected probe (e.g. home() threw) must not leave a permanently rejected entry in roots.
  homeThrows = true;
  await assert.rejects(projectOf(io, { cwd: "/reject-repo" }), /transient home failure/);
  homeThrows = false;
  assert.deepEqual(await projectOf(io, { cwd: "/reject-repo" }), { root: "/reject-repo", machine: null, tracked: false });

  // 3. A hung index check must not block future checks on the same repo after staleness.
  calls = 0;
  assert.deepEqual(await projectOf(io, { cwd: "/hung-index" }), { root: "/hung-index", machine: null, tracked: false });
  const stuckIndex = projectOf(io, { cwd: "/hung-index" });
  void stuckIndex;
  now += 9_000;
  assert.deepEqual(await projectOf(io, { cwd: "/hung-index" }), { root: "/hung-index", machine: null, tracked: false });
});
