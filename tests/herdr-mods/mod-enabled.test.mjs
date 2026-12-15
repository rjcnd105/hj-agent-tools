import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { runInNewContext } from "node:vm";
import { createModConfig, expandHome, SETTINGS_REV } from "../../herdr/lib/mod-config.js";
import { projectLocation } from "../../herdr/lib/mod-project.js";
import { defaultsOf, resolve } from "../../herdr/lib/mod-settings.js";
import { shownIn } from "../../herdr/lib/shown.js";
import * as changesModel from "../../herdr/hj-changes/model.js";
import * as teamModel from "../../herdr/hj-team/model.js";
import { resolveHcTeam } from "../../herdr/lib/decision-inbox.js";
import * as usageModel from "../../herdr/hj-usage/model.js";

async function panel(mod, { settings = { enabled: false }, rawSettings = JSON.stringify(settings), props = {},
  projects = new Map(), onProjectRead, onExec, onHc, onRead } = {}) {
  const base = new URL(`../../herdr/hj-${mod}/`, import.meta.url);
  const { default: declaration } = await import(new URL("settings.js", base));
  const source = await readFile(new URL("main.js", base), "utf8");
  const className = source.match(/export default class (\w+)/)[1];
  const visibleText = [], visibleIds = new Set(), watches = [], timers = [], commands = [], projectExecs = [], reads = [], writes = [], errors = [];
  const configDir = `/home/test/.herdr/${declaration.mod}`;
  const configPath = `${configDir}/${declaration.file}`;
  let raw = rawSettings, rev = 0, focus = null, machine = null, notifications = 0;
  let now = 1_800_000_000_000;
  const clock = (repeat) => (delay, callback) => {
    const timer = { repeat, delay, callback, live: true, cancel() { this.live = false; } };
    timers.push(timer);
    return timer;
  };
  const cx = {
    spawn(fn) { Promise.resolve().then(() => fn(cx)).catch(error => errors.push(error)); },
    notify() { notifications++; }, focus_handle: () => ({ focus() {} }), sleep: async () => {},
    timer: { after: clock(false), every: clock(true) },
  };
  function element() {
    const el = new Proxy({}, { get(_target, key) {
      if (key === "when") return (condition, fn) => condition ? fn(el) : el;
      if (key === "id") return (id) => { visibleIds.add(id); return el; };
      if (key === "child") return (child) => { if (typeof child === "string") visibleText.push(child); return el; };
      return () => el;
    } });
    return el;
  }
  const fields = { new: ({ value = "" } = {}) => ({ on() {}, set_value() {}, value: () => value, release() {} }) };
  class Scroller {
    measure() {}
    indexAt() { return -1; }
    visible() { return [0, 0]; }
    setContent() {}
    view() { return element(); }
  }
  const Mod = runInNewContext(source.replace(/^import [^;]*;\n/gm, "").replace("export default class", "class") + `\n${className}`, {
    ...changesModel, ...teamModel, ...usageModel,
    // One real provider is enough to exercise Usage's scheduled execs without network IO.
    PROVIDERS: usageModel.PROVIDERS.filter(({ id }) => id === "opencode"),
    createModConfig, defaultsOf, expandHome, declaration, shownIn, projectLocation, SETTINGS_REV, resolve,
    Scroller, TextareaState: fields, Textarea: { new: element },
    createFlowCanvas: () => ({ dispose() {} }), resolveHcTeam,
    InboxView: class {
      sync() { this.active = true; }
      stop() { this.active = false; }
      scope() { return null; }
    },
    View: class {}, div: element, svg: element, h_flex: element, v_flex: element, v_virtual_list: element,
    Button: { new: element }, Popover: { new: element }, Scrollbar: { vertical: element }, InputState: fields, Input: { new: element },
    Date: { now: () => now },
    window: Object.assign(() => ({ visible: true, active: true }), { viewport_size: () => ({ height: 820 }) }),
    herdrWindow: () => ({ visible: true }),
    spaces: () => [{ id: "s", folder: "/repo", active: true, machine, tabs: [] }],
    panes: () => [], terminals: () => [], agents: () => [], focused: () => focus,
    props: () => props, layout: () => ({}), settings: () => ({}), theme: () => ({}), checking: () => false,
    localStorage: { getItem: () => null, setItem() {} }, shared: key => key === SETTINGS_REV ? rev : null,
    setShared(key, value) { if (key === SETTINGS_REV) rev = value; }, nextCommand: () => new Promise(() => {}),
    home: () => "/home/test", fetch: () => assert.fail("unexpected network call"),
    exec: async (command, args, options) => {
      if (command.endsWith("printenv")) return { code: 1, stdout: "", stderr: "" };
      if (command === "git" && args[0] === "-C") {
        const cwd = args[1];
        projectExecs.push({ cwd, on: options?.on });
        if (args[2] === "ls-files") return { code: 0, stdout: "" };
        if (!projects.has(cwd)) return { code: 128, stdout: "" };
        return { code: 0, stdout: [cwd, options?.on ? "/remote/home" : "", "0"].join("\0") };
      }
      commands.push([command, ...args]);
      const override = onExec?.(command, args, options);
      if (override !== undefined) return override;
      if (command === "git" && args[0] === "rev-parse") return { code: 0, stdout: "/repo\n" };
      if (command === "which" && args[0] === "hc-team") return { code: 0, stdout: "/hc-team\n" };
      if (args[0] === "preset" && args[1] === "list") return { code: 0, stdout: JSON.stringify({ presets: [], presetsDir: configDir }) };
      if (command.endsWith("hc-team") || command === "opencode") return { code: 0, stdout: "{}" };
      return { code: 0, stdout: "", stderr: "" };
    },
    hc: async (args) => { commands.push(["hc", ...args]); return onHc?.(args) ?? { code: 0, stdout: "" }; },
    readTextFile: async (path, opts) => {
      reads.push(path);
      if (path === configPath) return raw;
      for (const [cwd, value] of projects) {
        if (path === `${cwd}/.herdr/${declaration.mod}/${declaration.file}`) {
          assert.equal(opts?.on, machine ?? undefined);
          await onProjectRead?.(cwd);
          return JSON.stringify(value);
        }
      }
      return onRead?.(path) ?? null;
    },
    writeTextFile: async (path, next, previous) => {
      assert.equal(path, configPath);
      assert.equal(previous, raw);
      writes.push(JSON.parse(next));
      raw = next;
    },
    watchFolder: (dir) => {
      const watch = { dir, live: true, finish: null };
      const pending = new Promise(resolve => { watch.finish = paths => { watch.live = false; resolve(paths); }; });
      pending.cancel = () => watch.finish([]);
      watches.push(watch);
      return pending;
    },
  }, { filename: `hj-${mod}/main.js` });
  const view = new Mod();
  // The Run Flow timer reads boards independently from the window's graph builder.
  if (props.dialog === "run-flow") view.dialog = () => element().child("Run Flow");
  const flush = async () => {
    await new Promise(setImmediate);
    assert.deepEqual(errors, []);
  };
  return {
    view, cx, commands, reads, configPath, projectExecs, writes,
    notifications: () => notifications,
    move(cwd, { space = "s", pane = "p1", on = null } = {}) { focus = { space, pane, cwd }; machine = on; },
    bump() { rev++; },
    hasElement: (id) => visibleIds.has(id),
    async render() {
      visibleText.length = 0;
      visibleIds.clear();
      const before = [commands.length, projectExecs.length, reads.length];
      // Herdr supplies a call-scoped Context to render, not the AsyncContext from init/spawn.
      view.render({ ...cx, notify: () => assert.fail("cannot notify through a render Context") });
      assert.deepEqual([commands.length, projectExecs.length, reads.length], before, "render itself performs no native IO");
      await flush();
      return [...visibleText];
    },
    activeTimers: () => timers.filter(timer => timer.live),
    async tick(timer, { queued = false } = {}) {
      if (!queued) assert.equal(timer.live, true);
      if (!timer.repeat) timer.live = false;
      now += timer.delay;
      timer.callback(cx);
      await flush();
    },
    configWatchCount: () => watches.filter(watch => watch.dir === configDir && watch.live).length,
    async edit(next, changed = configPath) {
      raw = JSON.stringify(next);
      const waiting = watches.filter(watch => watch.dir === configDir && watch.live);
      assert.ok(waiting.length, "settings watch stays live when the mod is disabled");
      for (const watch of waiting) watch.finish([changed]);
      await flush();
    },
    flush,
  };
}

for (const [mod, title] of [["changes", "Changes"], ["files", "Files"], ["usage", "Usage"]]) {
  test(`${title} stops polling when disabled and resumes from effective settings`, async () => {
    const usage = mod === "usage";
    const disabledText = usage ? "Off" : `${title} is disabled.`;
    const m = await panel(mod, { props: usage ? { part: "status" } : {} });
    m.view.init(null, m.cx);
    if (usage) m.view.setOpen(true, m.cx);
    await m.flush();
    assert.ok((await m.render()).includes(disabledText));
    assert.equal(m.activeTimers().length, 0);
    assert.equal(m.commands.length, 0);
    assert.ok(m.reads.includes(m.configPath), "startup read settings before attempting panel work");

    await m.edit({ enabled: true });
    assert.ok(!(await m.render()).includes(disabledText));
    const [running] = m.activeTimers();
    assert.equal(running.delay, usage ? 30_000 : 10_000);
    assert.ok(m.commands.length, "enable resumes panel IO");
    await m.tick(running);
    const [next] = m.activeTimers();
    assert.ok(next && next !== running, "recurring timer rearms while enabled");

    await m.edit({ enabled: false });
    assert.equal(m.activeTimers().length, 0, "cancel timer immediately on reload");
    assert.ok((await m.render()).includes(disabledText));
    const commandCount = m.commands.length;
    await m.tick(next, { queued: true });
    assert.equal(m.commands.length, commandCount, "even a previously queued tick cannot start exec");
    assert.equal(m.activeTimers().length, 0);

    await m.edit({});
    assert.ok(!(await m.render()).includes(disabledText));
    assert.equal(m.activeTimers().length, 1, "legacy file without enabled keeps the panel active");
    await m.view.close();
  });
}

for (const [mod, props, label, delay] of [
  ["changes", {}, "Changes", 10_000],
  ["files", {}, "Files", 10_000],
  ["usage", { part: "status" }, "Usage limits", 30_000],
  ["team", { dialog: "run-flow" }, "Run Flow", 5_000],
]) {
  test(`${mod} starts enabled with default settings if the first file is malformed`, async (t) => {
    t.mock.method(console, "error", () => {});
    for (const rawSettings of ["{ invalid", "null"]) {
      const m = await panel(mod, { props, rawSettings });
      m.view.init(null, m.cx);
      if (mod === "usage") m.view.setOpen(true, m.cx);
      await m.flush();
      assert.ok((await m.render()).includes(label), `${mod} displays its content for ${rawSettings}`);
      assert.ok(m.activeTimers().some(timer => timer.delay === delay), `${mod} schedules polling for ${rawSettings}`);
      await m.view.close();
    }
  });
}

for (const [mod, props, disabledText, defaultDelay] of [
  ["changes", {}, "Changes is disabled.", 10_000],
  ["files", {}, "Files is disabled.", 10_000],
  ["usage", { part: "status" }, "Off", 30_000],
  ["team", { dialog: "run-flow" }, "Team is disabled.", 5_000],
]) {
  test(`${mod} follows focused Projects and hub revisions even while disabled`, async () => {
    const repo = { pollMs: 4_000 }, other = { enabled: false };
    const projects = new Map([["/repo", repo], ["/other", other]]);
    let release;
    const pending = new Promise(resolve => { release = resolve; });
    const m = await panel(mod, { props, projects, settings: { enabled: true },
      onProjectRead: cwd => cwd === "/other" ? pending : undefined,
    });
    const projectPath = (cwd) => `${cwd}/.herdr/hj-${mod}/${m.configPath.split("/").at(-1)}`;
    // A peek has a cwd but no pane, so settings use the active space's folder.
    m.move("/detached", { pane: null });
    m.view.init(null, m.cx);
    if (mod === "usage") m.view.setOpen(true, m.cx);
    await m.flush();
    assert.ok(!(await m.render()).includes(disabledText));
    const running = m.activeTimers().find(timer => timer.delay === defaultDelay);
    assert.ok(running, "legacy Project pollMs is ignored");
    assert.deepEqual(m.projectExecs, [{ cwd: "/repo", on: undefined }]);
    assert.ok(m.reads.includes(projectPath("/repo")));

    const beforeMove = [m.commands.length, m.reads.length];
    m.move("/other", { on: "remote" });
    await m.tick(running, { queued: true }); // can fire before the first render of the new focus
    assert.deepEqual([m.commands.length, m.reads.length], beforeMove, "the queued tick cannot work under the previous Project");
    for (let frame = 0; frame < 2; frame++) {
      const text = await m.render();
      assert.ok(text.includes("Loading settings…"));
      assert.ok(m.hasElement(mod === "usage" ? "usage-gauge" : mod === "team" ? "teams" : mod), "the control or panel stays visible");
      assert.ok(!text.includes(disabledText), "the new Project has no confirmed config while its read is blocked");
    }
    assert.deepEqual(m.projectExecs.slice(1), [{ cwd: "/other", on: "remote" }]);
    assert.equal(m.commands.length, beforeMove[0], "no panel commands during the Project read");
    assert.deepEqual(m.reads.slice(beforeMove[1]), [m.configPath, projectPath("/other")], "only settings are read");
    release();
    await m.flush();
    assert.ok((await m.render()).includes(disabledText));
    assert.equal(running.live, false);
    assert.equal(m.commands.length, beforeMove[0], "the disabled target has not run any panel commands since the move");
    assert.deepEqual(m.reads.slice(beforeMove[1]), [m.configPath, projectPath("/other")]);
    const counts = [m.commands.length, m.projectExecs.length, m.reads.length];
    await m.tick(running, { queued: true });
    await m.render();
    await m.render();
    assert.deepEqual([m.commands.length, m.projectExecs.length, m.reads.length], counts,
      "the cancelled tick and renders of the same revision/machine/cwd do no IO");

    Object.assign(other, { enabled: true, pollMs: 6_000 });
    assert.ok((await m.render()).includes(disabledText), "a Project file edit is observed after its revision");
    m.bump();
    await m.render();
    assert.ok(!(await m.render()).includes(disabledText));
    assert.deepEqual(m.projectExecs.slice(2), [{ cwd: "/other", on: "remote" }]);
    assert.equal(m.reads.filter(path => path === projectPath("/other")).length, 2);
    assert.ok(m.activeTimers().some(timer => timer.delay === defaultDelay));
    await m.view.close();
  });
}

test("Files wakes for a new Project even when its settings bytes match the previous Project", async () => {
  const m = await panel("files", {
    settings: {}, projects: new Map([["/repo", { pollMs: 4_000 }], ["/other", { pollMs: 4_000 }]]),
  });
  m.view.init(null, m.cx);
  await m.flush();
  await m.render();
  const before = m.notifications();
  m.move("/other");
  assert.ok((await m.render()).includes("Loading settings…"));
  assert.equal(m.notifications(), before + 1, "equal settings still schedule one redraw after the switch");
  assert.ok((await m.render()).includes("Files"));
  assert.ok(m.activeTimers().some(timer => timer.delay === 10_000));
  await m.view.close();
});

test("Usage keeps its gauge and accepts an open request before Project settings are ready", async () => {
  let release;
  const pending = new Promise(resolve => { release = resolve; });
  const m = await panel("usage", {
    props: { part: "status" }, settings: {}, projects: new Map([["/repo", {}]]),
    onProjectRead: () => pending,
  });
  m.view.init(null, m.cx);
  await m.render();
  assert.ok(m.hasElement("usage-gauge"));
  const beforeClick = m.notifications();
  m.view.setOpen(true, m.cx);
  assert.equal(m.notifications(), beforeClick + 1, "clicking the gauge while settings are still loading notifies immediately");
  assert.ok((await m.render()).includes("Loading settings…"));
  assert.equal(m.commands.length, 0);
  assert.equal(m.activeTimers().length, 0);
  release();
  await m.flush();
  assert.ok((await m.render()).includes("Usage limits"));
  assert.ok(m.commands.some(([command]) => command === "opencode"));
  assert.equal(m.activeTimers().length, 1);
  m.view.close();
});

test("Team ignores legacy Project and Global executable paths and timeouts", async () => {
  const presetLists = [];
  const m = await panel("team", {
    settings: { hcTeamBin: "/global/hc-team", presetTimeoutMs: 3_000 },
    projects: new Map([["/repo", { hcTeamBin: "/project/hc-team", presetTimeoutMs: 2_000 }]]),
    onExec(bin, [cmd, op], options) {
      if (cmd === "preset" && op === "list") presetLists.push([bin, options.timeout]);
    },
  });
  m.view.init(null, m.cx);
  await m.flush();
  assert.ok((await m.render()).includes("Presets"));
  assert.deepEqual(presetLists, [["/hc-team", 8_000]]);
  await m.view.close();
});

test("Review follows Project font sizes and its gear only writes the Global file", async () => {
  const m = await panel("review", {
    settings: { codeFontSize: 12 },
    projects: new Map([["/repo", { codeFontSize: 20 }], ["/other", {}]]),
  });
  m.view.init(null, m.cx);
  await m.render();
  await m.render();
  assert.equal(m.view.metrics.size, 20);
  assert.equal(m.configWatchCount(), 0);
  const steadyReads = m.reads.length;
  await m.render();
  assert.equal(m.reads.length, steadyReads);

  m.view.setConfig({ codeFontSize: 16 }, m.cx);
  await m.flush();
  assert.deepEqual(m.writes, [{ codeFontSize: 16 }]);
  await m.render();
  await m.render();
  assert.equal(m.view.metrics.size, 20, "the Global write does not shadow Project");
  assert.equal(m.reads.filter(path => path === "/repo/.herdr/hj-review/config.json").length, 2,
    "a successful gear write advances the shared revision and rereads the Project");

  m.move("/other");
  await m.render();
  await m.render();
  assert.equal(m.view.metrics.size, 16, "with no override the second Project uses the updated Global value");
  m.view.close();
});

test("Changes starts no metadata reads after being disabled during subagent discovery", async () => {
  let finishList;
  const waitingForList = new Promise(resolve => { finishList = resolve; });
  const m = await panel("changes", {
    settings: { enabled: true },
    onExec: command => command === "ls" ? waitingForList : undefined,
    onHc: () => ({ code: 0, stdout: '{"foreground":{"pid":7}}' }),
    onRead: path => path.endsWith("/sessions/7.json") ? '{"sessionId":"s1","cwd":"/repo"}' : null,
  });
  m.view.init(null, m.cx);
  await m.flush();
  const discovery = m.view.discover("t7");
  await m.flush();
  assert.ok(m.commands.some(([command]) => command === "ls"), "discovery is waiting for the directory listing");
  await m.edit({ enabled: false });
  finishList({ code: 0, stdout: "agent-a.meta.json\nagent-b.meta.json\n" });
  await discovery;
  assert.equal(m.reads.filter(path => path.endsWith(".meta.json")).length, 0);
  m.view.close();
});

test("Team keeps reading settings while disabled and stops refreshing presets", async () => {
  const m = await panel("team", { settings: { enabled: false, hcTeamBin: "/hc-team" } });
  m.view.init(null, m.cx);
  await m.flush();
  assert.ok((await m.render()).includes("Team is disabled."));
  assert.equal(m.commands.length, 0);
  assert.equal(m.activeTimers().length, 0);
  await m.edit({ hcTeamBin: "/hc-team" });
  assert.ok((await m.render()).includes("Presets"));
  assert.ok(m.commands.some(([bin, action, op]) => bin === "/hc-team" && action === "preset" && op === "list"));
  assert.equal(m.configWatchCount(), 1, "presets and settings share one watch when stored together");
  const beforePresetWrite = m.commands.length;
  await m.edit({ hcTeamBin: "/hc-team" }, m.configPath.replace("_config.json", "example.json"));
  assert.ok(m.commands.slice(beforePresetWrite).some(([, action, op]) => action === "preset" && op === "list"),
    "editing a preset still refreshes the list when settings are unchanged");
  await m.edit({ hcTeamBin: "/hc-team", enabled: false });
  assert.ok((await m.render()).includes("Team is disabled."));
  const commandCount = m.commands.length;
  m.view.refresh(m.cx);
  await m.flush();
  assert.equal(m.commands.length, commandCount);
  await m.view.close();
});

test("Team Run Flow cancels its periodic board reads while disabled and can resume", async () => {
  const m = await panel("team", { props: { dialog: "run-flow" } });
  m.view.init(null, m.cx);
  await m.flush();
  assert.ok((await m.render()).includes("Team is disabled."));
  assert.equal(m.activeTimers().filter(timer => timer.repeat).length, 0);
  assert.equal(m.commands.length, 0);
  await m.edit({ enabled: true });
  assert.ok((await m.render()).includes("Run Flow"));
  assert.equal(m.view.inbox.active, true);
  const timer = m.activeTimers().find(timer => timer.repeat);
  assert.equal(timer.delay, 5_000);
  m.view.runFlowIds = ["r1"];
  await m.tick(timer);
  assert.ok(m.reads.some(path => path.endsWith("/r1/events.jsonl")));

  await m.edit({ enabled: false });
  assert.equal(m.activeTimers().filter(timer => timer.repeat).length, 0);
  assert.equal(m.view.inbox.active, false);
  const counts = [m.reads.length, m.commands.length];
  await m.tick(timer, { queued: true });
  assert.deepEqual([m.reads.length, m.commands.length], counts);
  await m.edit({});
  await m.render();
  assert.equal(m.activeTimers().filter(timer => timer.repeat).length, 1);
  await m.view.close();
});
