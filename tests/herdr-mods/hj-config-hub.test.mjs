import assert from "node:assert/strict";
import { readdir, readFile } from "node:fs/promises";
import test from "node:test";
import { runInNewContext } from "node:vm";
import { createModConfig, ensureProjectIgnore, expandHome, INVALID_SETTINGS_JSON, projectSettingsFolder, readProjectSettings,
  SETTINGS_CONFLICT, SETTINGS_REV } from "../../herdr/lib/mod-config.js";
import { projectLocation, projectOf } from "../../herdr/lib/mod-project.js";
import { fieldsOf, hasPathDefault, inspect, overridable, rawValueAt, resolve, withValue } from "../../herdr/lib/mod-settings.js";
import filesDeclaration from "../../herdr/hj-files/settings.js";
import teamDeclaration from "../../herdr/hj-team/settings.js";
import usageDeclaration from "../../herdr/hj-usage/settings.js";
import { HJ_CONFIG, patternError } from "../../herdr/lib/hj-config.js";

const source = await readFile(new URL("../../herdr/hj-config/main.js", import.meta.url), "utf8");
const field = (key, type, defaultValue, extra) => ({ key, type, default: defaultValue, label: key, description: `${key} description`, ...extra });
const alpha = { mod: "hj-alpha", title: "alpha", icon: "custom.svg", file: "prefs.json", envVars: ["TEST_SETTINGS"], fields: [
  field("flag", "bool", true),
  field("count", "int", 5, { min: 1, max: 8 }),
  field("ratio", "number", 2, { min: 1, max: 3, step: 0.1 }),
  field("name", "text", "default name"),
  field("colors.main", "color", "#aabbcc"),
  field("command", "path", null, { nullable: true }),
  field("keys", "list", ["right"], { options: [{ value: "left", label: "Left" }, "right"] }),
  field("items", "list", []),
] };
const zulu = { mod: "hj-zulu", title: "Zulu", icon: "other.svg", fields: [field("editors", "custom", [])] };
const zuluPath = "/case-home/.herdr/hj-zulu/config.json";
const configPath = "/case-home/overrides/ui/prefs.json";
const linksPath = "/case-home/.herdr/hj-config/config.json";
const repo = "/repo/main", worktree = "/worktree/active";
const projectPath = `${repo}/.herdr/hj-alpha/prefs.json`;
const projectLinks = `${repo}/.herdr/hj-config/config.json`;
const ignorePath = `${repo}/.herdr/.gitignore`;
const linksRaw = '{"links":{"browser":"Safari","agentsClick":true,"patterns":["("],"unknown":"unchanged"},"future":1}';

// Drive the actual view callbacks and config helper with stand-ins for the native host.
function harness(initial = { colors: { unrelated: true }, unknown: "keep" }, registry = [zulu, alpha, HJ_CONFIG.settings],
  { location = null, machine = null, tracked = false, hasHerdr = false, files = [], agent = null, liveTerminals = [], onExec } = {}) {
  const fs = new Map([[linksPath, linksRaw], [configPath, JSON.stringify(initial)], [zuluPath, '{"editors":[]}'], ...files]);
  const jobs = [], timers = [], reads = [], readMachines = [], writes = [], inputs = [], commands = [], focused = [], sharedWrites = [], sends = [];
  let rendering = false, onWrite = () => {}, closes = 0, rev = 0;
  const cx = { focus_handle: () => { const handle = { focus() { focused.push(handle); }, release() {} }; return handle; },
    stop_propagation() {}, notify() {},
    spawn(fn) { jobs.push(Promise.resolve().then(() => fn(cx))); },
    timer: { after(_ms, fn) { timers.push(fn); } },
  };
  function element(kind, id) {
    const node = { kind, id, kids: [], props: {}, events: {} };
    return new Proxy(node, { get(target, key, el) {
      if (key in target && key !== "id") return target[key];
      if (key === "id") return (value) => { target.id = value; return el; };
      if (key === "child") return (child) => { node.kids.push(child); return el; };
      if (key === "children") return (children) => { node.kids.push(...children); return el; };
      if (key === "when") return (value, fn) => value ? fn(el) : el;
      if (key.startsWith("on_")) return (fn) => { node.events[key] = fn; return el; };
      return (...args) => { node.props[key] = args[0]; return el; };
    } });
  }
  function inputState({ value = "", placeholder } = {}) {
    assert.equal(rendering, false, "InputState must be allocated outside render");
    const handlers = {};
    const input = {
      value: () => { assert.equal(input.released, false); return value; },
      set_value(text) { assert.equal(input.released, false); value = text; },
      set_step() {}, set_min() {}, set_max() {}, on: (event, fn) => { handlers[event] = fn; },
      released: false, release() { assert.equal(input.released, false); input.released = true; },
      blur() { input.emit("blur"); },
      emit(event) { handlers[event]?.({}, cx); }, type(text) { value = text; input.emit("change"); }, placeholder,
    };
    inputs.push(input);
    return input;
  }
  const host = {
    createModConfig, ensureProjectIgnore, expandHome, INVALID_SETTINGS_JSON, projectSettingsFolder, readProjectSettings, SETTINGS_CONFLICT, SETTINGS_REV,
    projectLocation, projectOf, fieldsOf, hasPathDefault, inspect, overridable, rawValueAt, resolve, withValue, HJ_CONFIG, patternError, registry,
    View: class {}, div: () => element("div"), svg: (name) => element("svg").src(name),
    h_flex: () => element("h_flex"), v_flex: () => element("v_flex"),
    ...Object.fromEntries(["Button", "Switch", "Toggle"].map((kind) => [kind, { new: (id) => element(kind, id) }])),
    InputState: { new: inputState },
    Input: { new: (input) => element("Input").input(input) },
    NumberInput: { new: (input) => element("NumberInput").input(input) },
    checking: () => false, closeOverlay() { closes++; view.close(); }, home: () => "/case-home", props: () => ({ overlay: "test" }),
    theme: () => ({ border: "#223344", blocked: "#aa1020", accent: "#3388aa", working: "#965809" }),
    settings: () => ({}), window: () => ({ platform: "macos" }),
    spaces: () => [{ active: true, id: "space", folder: "/not-a-repo", machine }],
    focused: () => location ? { space: "space", pane: "pane", cwd: location, agent } : null,
    agents: () => liveTerminals.filter((terminal) => terminal.program?.agent),
    terminals: () => liveTerminals,
    async hc(args) {
      assert.equal(rendering, false, "render must not send agent prompts");
      sends.push(args);
      return { code: 0 };
    },
    shared: (key) => key === SETTINGS_REV ? rev : undefined,
    setShared: (key, value) => { sharedWrites.push([key, value]); rev = value; },
    async exec(command, args, options) {
      assert.equal(rendering, false, "render must not launch commands");
      commands.push([command, ...args]);
      const override = onExec?.(command, args, options);
      if (override !== undefined) return override;
      if (command === "git" && [worktree, repo].includes(args[1])) {
        if (args[2] === "-c") return { code: 0, stdout: [repo, options?.on ? "/remote/home" : "", tracked ? "1" : "0"].join("\0") };
        if (args[2] === "ls-files") return { code: 0, stdout: tracked ? ".herdr/example.json\0" : "" };
      }
      if (command === "sh") return { code: hasHerdr && !fs.has(ignorePath) ? 0 : 1 };
      if (["/usr/bin/open", "/bin/mkdir"].includes(command)) return { code: 0 };
      return args[0] === "TEST_SETTINGS" ? { code: 0, stdout: "~/overrides/ui\n" } : { code: 1 };
    },
    async readTextFile(path, options) {
      assert.equal(rendering, false, "render must not read files");
      reads.push(path); readMachines.push(options?.on);
      return fs.get(path) ?? null;
    },
    async writeTextFile(path, value, expected) {
      writes.push({ path, value, expected });
      onWrite(path, writes.length);
      if ((fs.get(path) ?? null) !== expected) throw new Error("CAS conflict");
      fs.set(path, value);
    },
  };
  const View = runInNewContext(source.replace(/^import [^;]*;\n/gm, "").replace("export default class ", "class ") + "\nHjConfig", host);
  const view = new View();
  function render() {
    rendering = true;
    try { return view.render(); } finally { rendering = false; }
  }
  function* walk(node) {
    yield node;
    if (node && typeof node !== "string") for (const child of node.kids) yield* walk(child);
  }
  function byId(id) {
    // Use the element's own descriptor; the shell builder also exposes an id(...) setter.
    return [...walk(render())].find((node) => node && typeof node !== "string" && Object.getOwnPropertyDescriptor(node, "id")?.value === id);
  }
  function inputNode(key) {
    return [...walk(byId(`hj-config-row-${key}`))].find((node) => node?.kind === "Input" || node?.kind === "NumberInput");
  }
  return { view, cx, fs, inputs, reads, readMachines, writes, commands, focused, byId, inputNode, sharedWrites, sends, get closes() { return closes; },
    setOnWrite(fn) { onWrite = fn; }, move(cwd) { location = cwd; }, setTracked(value) { tracked = value; },
    focusAgent(address) { agent = address; },
    takeJob: () => jobs.shift(),
    click(id) { const found = byId(id); assert.ok(found, id); found.events.on_click({}, cx); },
    async settle() {
      while (timers.length) timers.shift()(cx);
      while (jobs.length) await jobs.shift();
    },
    strings(node = render()) { return [...walk(node)].filter((child) => typeof child === "string"); },
    effective() { return JSON.parse(fs.get(configPath)); },
  };
}

async function open(h) {
  h.view.init(null, h.cx);
  assert.deepEqual(h.reads, []);
  assert.equal(h.inputs.length, 0);
  await h.settle();
  h.click("hj-config-nav-hj-alpha");
  await h.settle();
}

function enter(h, key, text, event = "submit") {
  const input = h.inputNode(key).props.input;
  input.type(text);
  input.emit(event);
  return input;
}

test("hub pins Links, sorts declarations by title, resolves the actual path, and releases tab inputs", async () => {
  const h = harness();
  h.view.init(null, h.cx);
  const nav = h.byId("hj-config-nav");
  assert.deepEqual(h.strings(nav), ["Links", "alpha", "Zulu"]);
  assert.ok(h.strings().includes("Loading Links settings…"));
  assert.ok(h.strings().includes("Resolving Project…"));
  assert.equal(h.byId("hj-config-scope-project").props.disabled, true);
  await h.settle();
  assert.ok(h.strings().includes("Global only · Current folder is not a Git repository"));
  const first = h.inputs.slice();
  assert.deepEqual(h.reads, [linksPath]);
  h.click("hj-config-nav-hj-alpha");
  assert.equal(first.every((input) => input.released), true);
  assert.ok(h.strings().includes("Loading alpha settings…"));
  await h.settle();
  assert.deepEqual(h.reads, [linksPath, configPath]);
  assert.equal(h.byId("hj-config-path").props.tooltip, configPath);
  assert.ok(h.strings().includes("Default"));
  assert.equal(h.inputNode("name").props.w, 240);
  h.click("hj-config-esc");
  assert.equal(h.inputs.every((input) => input.released), true);
});

test("seven row types write through CAS and Reset removes only the selected key", async () => {
  const h = harness();
  await open(h);
  h.setOnWrite((path, attempt) => {
    if (attempt === 1) h.fs.set(path, '{"unknown":"keep","colors":{"unrelated":true},"external":7}');
  });
  h.click("hj-config-switch-flag");
  await h.settle();
  assert.equal(h.writes.length, 2);
  assert.match(h.writes[1].expected, /"external":7/);
  assert.equal(h.effective().flag, false);

  const count = enter(h, "count", "99");
  count.emit("blur"); // Enter followed by blur must not write twice.
  await h.settle();
  assert.equal(h.writes.length, 3);
  assert.equal(h.effective().count, 8);
  enter(h, "ratio", " 2.2 ", "blur");
  await h.settle();
  h.inputNode("ratio").events.on_step("increment", h.cx);
  await h.settle();
  assert.equal(h.effective().ratio, 2.3);
  enter(h, "name", "  alias  ", "blur");
  enter(h, "colors.main", " #102030 ");
  enter(h, "command", " ~/bin/task ");
  h.byId("hj-config-option-keys-0").events.on_change(true, h.cx);
  enter(h, "items", "Service, Inc.");
  await h.settle();
  assert.deepEqual(h.effective(), { unknown: "keep", external: 7, colors: { unrelated: true, main: "#102030" },
    flag: false, count: 8, ratio: 2.3, name: "alias", command: "~/bin/task", keys: ["left", "right"], items: ["Service, Inc."] });
  assert.equal(h.inputNode("name").props.w, 200);
  assert.equal(h.inputNode("command").props.w, 200);
  assert.ok(h.strings(h.byId("hj-config-row-name")).includes("Modified"));
  enter(h, "command", "  ");
  await h.settle();
  assert.equal(h.effective().command, null);
  assert.equal(h.byId("hj-config-reset-command"), undefined, "stored defaults need no Reset");
  enter(h, "command", "~/bin/another");
  await h.settle();
  h.click("hj-config-reset-command");
  h.click("hj-config-reset-colors.main");
  h.click("hj-config-remove-items-0");
  await h.settle();
  assert.equal(Object.hasOwn(h.effective(), "command"), false);
  assert.deepEqual(h.effective().colors, { unrelated: true });
  assert.deepEqual(h.effective().items, []);
  assert.ok(h.strings(h.byId("hj-config-row-command")).includes("Default"));
  assert.equal(h.reads.length, 2 + h.writes.length, "successful saves update the UI without a second file read");
});

test("invalid numeric, empty text and seven-digit color drafts stay off disk", async () => {
  const h = harness();
  await open(h);
  enter(h, "count", "4.2");
  enter(h, "ratio", "not a number", "blur");
  enter(h, "name", "  ", "blur");
  enter(h, "colors.main", "#1234567");
  await h.settle();
  assert.deepEqual(h.writes, []);
  const text = h.strings();
  for (const error of ["Enter a whole number.", "Enter a valid number.", "This value cannot be empty.",
    "Enter a hex color like #33435a or #33435aff."]) assert.ok(text.includes(error), error);
});

test("Links uses the shared rows and retains browser, modifier and regex file behavior", async () => {
  const h = harness();
  h.view.init(null, h.cx);
  await h.settle();
  assert.equal(h.inputNode("links.browser").props.input.value(), "Safari");
  assert.ok(h.strings(h.byId("hj-config-row-links.patterns")).includes("("));
  enter(h, "links.browser", "  ", "blur");
  h.byId("hj-config-option-links.agentsModifiers-0").events.on_change(true, h.cx);
  const pattern = enter(h, "links.patterns", "[");
  assert.ok(h.strings().some((s) => s.startsWith("Not a valid pattern: ")));
  await h.settle();
  assert.equal(h.writes.length, 2);
  pattern.emit("focus");
  h.byId("hj-config").events.on_key_down({ key: "escape" }, h.cx);
  assert.equal(pattern.value(), "");
  assert.equal(h.closes, 0);
  assert.equal(h.strings().some((s) => s.startsWith("Not a valid pattern: ")), false);
  enter(h, "links.patterns", " ^https?://example\\.org ");
  await h.settle();
  assert.deepEqual(JSON.parse(h.fs.get(linksPath)), { future: 1, links: { browser: "", agentsClick: true,
    agentsModifiers: ["control", "alt"], patterns: ["(", "^https?://example\\.org"], unknown: "unchanged" } });
  h.click("hj-config-switch-links.agentsClick");
  await h.settle();
  assert.equal(h.byId("hj-config-option-links.agentsModifiers-0").props.disabled, true);
});

test("a twice-stale CAS snapshot leaves disk intact and keeps Reload available across tab switches", async () => {
  const h = harness();
  await open(h);
  h.setOnWrite((path, attempt) => h.fs.set(path, JSON.stringify({ external: attempt })));
  h.click("hj-config-switch-flag");
  h.click("hj-config-nav-hj-zulu");
  await h.settle();
  assert.equal(h.writes.length, 2);
  assert.deepEqual(h.effective(), { external: 2 });
  assert.equal(h.byId("hj-config-reload"), undefined);
  h.click("hj-config-nav-hj-alpha");
  await h.settle();
  assert.ok(h.strings().includes("Couldn't save: the settings file changed on disk while editing."));
  h.click("hj-config-reload");
  await h.settle();
  assert.equal(h.byId("hj-config-reload"), undefined);
  assert.equal(h.byId("hj-config-switch-flag").props.checked, true);
});

test("a failed permission check shows Retry, not a CAS conflict", async () => {
  const h = harness();
  await open(h);
  h.setOnWrite(() => { throw new Error("Permission denied"); });
  h.click("hj-config-switch-flag");
  await h.settle();
  assert.equal(h.writes.length, 2);
  assert.deepEqual(h.sharedWrites, [], "failed Global writes do not publish a revision");
  assert.ok(h.strings().includes("Couldn't save changes: Permission denied"));
  assert.equal(h.byId("hj-config-reload"), undefined);
  h.setOnWrite(() => {});
  h.click("hj-config-retry");
  await h.settle();
  assert.equal(h.effective().flag, false);
  assert.deepEqual(h.sharedWrites, [[SETTINGS_REV, 1]]);
  assert.equal(h.byId("hj-config-retry"), undefined);
});

test("a stale failure cannot offer Retry over a successful newer edit of the same key", async () => {
  const h = harness();
  await open(h);
  h.setOnWrite((_path, attempt) => { if (attempt <= 2) throw new Error("Permission denied"); });
  enter(h, "name", "first");
  enter(h, "name", "second");
  await h.settle();
  assert.equal(h.writes.length, 3);
  assert.equal(h.effective().name, "second");
  assert.equal(h.byId("hj-config-retry"), undefined);
});

test("a successful edit does not dismiss another key's failed save", async () => {
  const h = harness();
  await open(h);
  h.setOnWrite((_path, attempt) => { if (attempt <= 2) throw new Error("Permission denied"); });
  enter(h, "name", "unsaved");
  await h.settle();
  h.click("hj-config-switch-flag");
  await h.settle();
  assert.equal(h.effective().flag, false);
  assert.equal(h.effective().name, undefined);
  h.click("hj-config-retry");
  await h.settle();
  assert.equal(h.effective().name, "unsaved");
  assert.equal(h.effective().flag, false);
});

test("broken JSON keeps editors off disk; open and reload act on the resolved path", async () => {
  const h = harness();
  h.fs.set(configPath, "{ invalid JSON");
  await open(h);
  assert.ok(h.strings().includes("Couldn't read ~/overrides/ui/prefs.json: invalid JSON. Fix the file on disk before editing."));
  assert.equal(h.inputNode("name"), undefined);
  assert.equal(h.byId("hj-config-switch-flag"), undefined);
  assert.deepEqual(h.writes, []);
  h.click("hj-config-open-file");
  await h.settle();
  assert.deepEqual(h.commands.at(-1), ["/usr/bin/open", "-t", configPath]);
  assert.equal(h.fs.get(configPath), "{ invalid JSON");
  h.fs.set(configPath, '{"name":"repaired"}');
  h.click("hj-config-reload");
  await h.settle();
  assert.equal(h.inputNode("name").props.input.value(), "repaired");
  h.click("hj-config-nav-hj-zulu");
  await h.settle();
  h.click("hj-config-open-editors");
  await h.settle();
  assert.deepEqual(h.commands.at(-1), ["/usr/bin/open", "-t", zuluPath]);
  assert.equal(h.writes.length, 0);
});

test("keyboard selects adjacent mods and Escape cancels a draft before closing", async () => {
  const h = harness();
  h.view.init(null, h.cx);
  await h.settle();
  h.byId("hj-config-nav-hj-config").events.on_key_down({ key: "down" }, h.cx);
  await h.settle();
  assert.equal(h.byId("hj-config-nav-hj-alpha").props.selected, true);
  assert.equal(h.focused.at(-1), h.byId("hj-config-nav-hj-alpha").props.track_focus);
  const input = h.inputNode("name").props.input;
  input.emit("focus");
  input.type("draft");
  h.byId("hj-config").events.on_key_down({ key: "escape" }, h.cx);
  await h.settle();
  assert.equal(input.value(), "default name");
  assert.equal(h.closes, 0);
  assert.deepEqual(h.writes, []);
  h.byId("hj-config").events.on_key_down({ key: "escape" }, h.cx);
  assert.equal(h.closes, 1);
});

test("Project scope pins the opening pane, displays the five sources, and writes sparse overrides", async () => {
  const global = { name: "My Global Name", count: 7, command: "~/bin/local", flag: true, unknown: "keep" };
  const raw = { count: 0, flag: false, command: "/project/blocked", future: { keep: true } };
  const h = harness(global, undefined, { location: worktree, hasHerdr: true, files: [[projectPath, JSON.stringify(raw)]] });
  h.view.init(null, h.cx);
  assert.deepEqual(h.commands, []);
  // Opening pins the prior pane before io is scheduled, not whatever a later frame sees.
  h.move("/different-repo");
  await h.settle();
  assert.equal(h.commands.find(([command]) => command === "git")[2], worktree);
  assert.deepEqual(h.reads.filter((path) => path.startsWith(repo)), [projectLinks, projectPath]);
  assert.ok(h.strings(h.byId("hj-config-project-strip")).includes(repo));
  assert.ok(h.strings(h.byId("hj-config-project-strip")).includes("Pinned on open"));

  h.click("hj-config-nav-hj-alpha");
  await h.settle();
  h.byId("hj-config-scope-global").events.on_key_down({ key: "right" }, h.cx);
  await h.settle();
  assert.equal(h.byId("hj-config-scope-project").props.selected, true);
  assert.equal(h.byId("hj-config-path").props.tooltip, projectPath);
  const badge = (key) => h.strings(h.byId(`hj-config-badge-${key}`))[0];
  for (const [key, label] of Object.entries({ name: "Inherited · Global", flag: "Overridden", ratio: "Default", count: "Invalid", command: "Global only" })) {
    assert.equal(badge(key), label);
  }
  assert.equal(h.inputNode("count").props.input.value(), "7");
  assert.equal(h.inputNode("command"), undefined);
  assert.ok(h.strings(h.byId("hj-config-row-count")).includes("Ignored value in file: 0"));
  assert.ok(h.strings(h.byId("hj-config-row-command")).includes("~/bin/local"));
  const count = () => h.strings(h.byId("hj-config-count-hj-alpha"))[0];
  assert.equal(count(), "1", "invalid and Global-only keys do not count");
  assert.ok(h.strings().includes(".herdr/ is not ignored by Git."));
  h.click("hj-config-fix-ignore");
  await h.settle();
  assert.equal(h.fs.get(ignorePath), "*\n");
  assert.equal(h.byId("hj-config-fix-ignore"), undefined);
  assert.deepEqual(h.sharedWrites, []);

  const readsBefore = h.reads.filter((path) => path === projectPath).length;
  enter(h, "name", "My Project Name");
  await h.settle();
  assert.deepEqual(JSON.parse(h.fs.get(projectPath)), { ...raw, name: "My Project Name" });
  assert.deepEqual(h.effective(), global);
  assert.deepEqual(h.sharedWrites, [[SETTINGS_REV, 1]]);
  assert.equal(h.reads.filter((path) => path === projectPath).length, readsBefore + 1, "no reread after CAS");
  assert.equal(count(), "2");
  assert.equal(badge("name"), "Overridden");
  h.click("hj-config-reset-name");
  await h.settle();
  assert.deepEqual(JSON.parse(h.fs.get(projectPath)), raw);
  assert.equal(h.inputNode("name").props.input.value(), global.name);
  assert.equal(badge("name"), "Inherited · Global");
  assert.equal(count(), "1");
  assert.deepEqual(h.sharedWrites, [[SETTINGS_REV, 1], [SETTINGS_REV, 2]]);
});

test("remote settings show the Project values but only Global is editable", async () => {
  const h = harness({ name: "Global name" }, undefined, { location: worktree, machine: "remote",
    files: [[projectPath, '{"name":"Remote name"}']] });
  await open(h);
  h.click("hj-config-scope-project");
  await h.settle();
  assert.equal(h.readMachines[h.reads.indexOf(projectPath)], "remote");
  assert.ok(h.strings().includes('Project Overrides are read-only on remote machine "remote".'));
  assert.ok(h.strings(h.byId("hj-config-row-name")).includes("Remote name"));
  assert.equal(h.inputNode("name"), undefined);
  assert.equal(h.byId("hj-config-reset-name"), undefined);
  assert.deepEqual(h.writes, []);
  h.click("hj-config-remote-global");
  await h.settle();
  assert.equal(h.inputNode("name").props.input.value(), "Global name");
});

test("a tracked .herdr is never read, and Recheck reveals the values only after untracking", async () => {
  const h = harness({}, undefined, { location: worktree, tracked: true, files: [[projectPath, '{"flag":false}']] });
  await open(h);
  h.click("hj-config-scope-project");
  await h.settle();
  assert.ok(h.strings().includes("Project Overrides disabled"));
  assert.ok(h.strings().includes("Project file blocked"));
  assert.equal(h.byId("hj-config-row-flag"), undefined);
  assert.equal(h.reads.some((path) => path.startsWith(repo)), false);
  assert.deepEqual(h.writes, []);
  h.setTracked(false);
  h.click("hj-config-recheck");
  await h.settle();
  assert.equal(h.byId("hj-config-recheck"), undefined);
  assert.equal(h.byId("hj-config-switch-flag").props.checked, false);
  assert.equal(h.reads.filter((path) => path === projectPath).length, 1);
});

test("a malformed Project file cannot overwrite disk or block its independent Global editor", async () => {
  const h = harness({ name: "Global" }, undefined, { location: worktree, files: [[projectPath, "[]"]] });
  await open(h);
  h.click("hj-config-scope-project");
  await h.settle();
  assert.ok(h.strings().includes(`Couldn't read ${projectPath}: invalid JSON. Fix the file on disk before editing.`));
  assert.equal(h.inputNode("name"), undefined);
  assert.deepEqual(h.writes, []);
  h.click("hj-config-scope-global");
  await h.settle();
  enter(h, "name", "New Global");
  await h.settle();
  assert.equal(h.effective().name, "New Global");
  assert.equal(h.fs.get(projectPath), "[]");
  assert.deepEqual(h.sharedWrites, [[SETTINGS_REV, 1]]);
  h.click("hj-config-scope-project");
  await h.settle();
  h.fs.set(projectPath, "{}");
  h.click("hj-config-reload");
  await h.settle();
  assert.equal(h.inputNode("name").props.input.value(), "New Global");
});

test("a malformed Global file disables Project controls and opens the Global file for repair", async () => {
  const h = harness({}, undefined, { location: worktree, files: [[projectPath, '{"flag":false}']] });
  h.fs.set(configPath, "{ invalid");
  await open(h);
  h.click("hj-config-scope-project");
  await h.settle();
  assert.equal(h.byId("hj-config-path").props.tooltip, projectPath);
  assert.ok(h.strings().includes("Couldn't read ~/overrides/ui/prefs.json: invalid JSON. Fix the file on disk before editing."));
  assert.equal(h.byId("hj-config-switch-flag"), undefined);
  h.click("hj-config-open-file");
  await h.settle();
  assert.deepEqual(h.commands.at(-1), ["/usr/bin/open", "-t", configPath]);
  assert.deepEqual(h.writes, []);
  assert.deepEqual(h.sharedWrites, []);
  h.fs.set(configPath, "{}");
  h.click("hj-config-reload");
  await h.settle();
  assert.equal(h.byId("hj-config-switch-flag").props.checked, false);
});

test("a standard enabled override contributes to the Project count", async () => {
  const path = `${repo}/.herdr/hj-files/${filesDeclaration.file ?? "config.json"}`;
  const h = harness({}, [HJ_CONFIG.settings, filesDeclaration], { location: worktree, files: [[path, '{"enabled":false}']] });
  h.view.init(null, h.cx);
  await h.settle();
  assert.deepEqual(h.strings(h.byId("hj-config-count-hj-files")), ["1"]);
  assert.equal(inspect(filesDeclaration, null, { enabled: false }, "enabled").source, "project");
});

test("hub lists only user-facing settings and ignores old keys already in files", async () => {
  const herdr = new URL("../../herdr/", import.meta.url);
  const registry = [HJ_CONFIG.settings];
  for (const name of await readdir(herdr)) {
    if (!name.startsWith("hj-")) continue;
    const entry = new URL(`${name}/settings.js`, herdr);
    await readFile(entry).then(async () => registry.push((await import(entry)).default), (error) => {
      if (error.code !== "ENOENT") throw error;
    });
  }
  const allowed = {
    "hj-agents": ["serversEnabled"], "hj-changes": ["enabled", "maxWorktrees"], "hj-files": ["enabled"],
    "hj-team": ["enabled"], "hj-usage": ["enabled", "openrouter.keyFile", "openrouter.managementKeyFile",
      "azure.credentialsFile", "azure.subscriptionId", "azure.scope", "azure.services"],
  };
  const legacy = {
    "hj-agents": { serverPollMs: "bad", serverRefreshMs: "bad", narrowSidebarPx: "bad", hcTeamBin: 42 },
    "hj-changes": { pollMs: "bad", statusJobs: "bad", claudeDir: 42, menuMod: 42, reviewMod: 42, maxWorktrees: 8 },
    "hj-files": { pollMs: "bad", perFolderLimit: "bad", totalLimit: "bad", menuMod: 42, enabled: true },
    "hj-team": { hcTeamBin: 42, presetTimeoutMs: "bad", stopTimeoutMs: "bad", launchTimeoutMs: "bad", visiblePresetRows: "bad" },
    "hj-usage": { antigravity: { command: 42 }, opencode: { command: 42 }, codex: { authFile: 42 }, azure: { command: 42 } },
  };
  const files = Object.entries(legacy).map(([mod, json]) => [
    `/case-home/.herdr/${mod}/${mod === "hj-team" ? "_config.json" : "config.json"}`, JSON.stringify(json),
  ]);
  const h = harness({}, registry, { files });
  h.view.init(null, h.cx);
  await h.settle();
  assert.equal(h.byId("hj-config-nav-hj-pane"), undefined);
  assert.equal(h.byId("hj-config-nav-hj-tabs"), undefined);
  for (const [mod, keys] of Object.entries(allowed)) {
    h.click(`hj-config-nav-${mod}`);
    await h.settle();
    assert.deepEqual([...h.view.section.rows].map(({ field }) => field.key), keys);
    assert.ok(!h.strings().includes("Invalid"));
  }
  assert.deepEqual(h.writes, []);
});

test("written defaults show Default without Reset in Global, but keep Overridden in Project", async () => {
  const h = harness({ name: "default name", flag: true, keys: ["right"], count: "5" }, undefined, { location: worktree,
    files: [[projectPath, '{"flag":true}']],
  });
  await open(h);
  for (const key of ["name", "flag", "keys", "count"]) {
    assert.deepEqual(h.strings(h.byId(`hj-config-badge-${key}`)), ["Default"]);
    assert.equal(h.byId(`hj-config-reset-${key}`), undefined);
  }
  h.click("hj-config-scope-project");
  await h.settle();
  assert.deepEqual(h.strings(h.byId("hj-config-badge-flag")), ["Overridden"]);
  assert.ok(h.byId("hj-config-reset-flag"));
  assert.deepEqual(h.writes, []);
});

test("Usage Global displays the key and credentials defaults as input values without creating a file", async () => {
  const h = harness({}, [HJ_CONFIG.settings, usageDeclaration]);
  h.view.init(null, h.cx);
  await h.settle();
  h.click("hj-config-nav-hj-usage");
  await h.settle();
  const defaults = {
    "openrouter.keyFile": "~/.config/sops-nix/secrets/rendered/env/OPENROUTER_API_KEY.env",
    "azure.credentialsFile": "~/.config/sops-nix/secrets/rendered/env/AZURE_COST.env",
  };
  for (const [key, value] of Object.entries(defaults)) {
    const { input } = h.inputNode(key).props;
    assert.equal(input.value(), value, key);
    assert.equal(input.placeholder, undefined, key);
    assert.deepEqual(h.strings(h.byId(`hj-config-badge-${key}`)), ["Default"]);
  }
  for (const [key, placeholder] of Object.entries({
    "openrouter.managementKeyFile": "None · Week uses Monday–Sunday UTC",
    "azure.subscriptionId": "From credentials file or az account",
    "azure.scope": "From credentials file or subscription",
  })) {
    const { input } = h.inputNode(key).props;
    assert.equal(input.placeholder, placeholder, key);
    assert.equal(input.value(), "", `${key} stays unset`);
  }
  const input = enter(h, "openrouter.keyFile", "");
  await h.settle();
  assert.equal(input.value(), defaults["openrouter.keyFile"]);
  assert.equal(h.fs.has("/case-home/.herdr/hj-usage/config.json"), false);
  assert.deepEqual(h.writes, []);
});

test("clearing a fixed path override deletes its key and restores the Default input", async () => {
  const path = "/case-home/.herdr/hj-usage/config.json";
  const h = harness({}, [HJ_CONFIG.settings, usageDeclaration], { files: [[path,
    '{"openrouter":{"keyFile":"~/override.env","unknown":true},"azure":{"credentialsFile":null}}',
  ]] });
  h.view.init(null, h.cx);
  await h.settle();
  h.click("hj-config-nav-hj-usage");
  await h.settle();
  assert.equal(h.inputNode("azure.credentialsFile").props.input.value(), "~/.config/sops-nix/secrets/rendered/env/AZURE_COST.env");
  assert.deepEqual(h.strings(h.byId("hj-config-badge-azure.credentialsFile")), ["Default"]);
  assert.equal(h.inputNode("openrouter.keyFile").props.input.value(), "~/override.env");
  const input = enter(h, "openrouter.keyFile", "");
  await h.settle();
  assert.equal(input.value(), "~/.config/sops-nix/secrets/rendered/env/OPENROUTER_API_KEY.env");
  assert.deepEqual(h.strings(h.byId("hj-config-badge-openrouter.keyFile")), ["Default"]);
  assert.deepEqual(JSON.parse(h.fs.get(path)), { openrouter: { unknown: true }, azure: { credentialsFile: null } });
  assert.equal(h.writes.length, 1);
});

test("Usage Project shows fallbacks on read-only null/empty values and below overrides", async () => {
  const global = "/case-home/.herdr/hj-usage/config.json", path = `${repo}/.herdr/hj-usage/config.json`;
  const h = harness({}, [HJ_CONFIG.settings, usageDeclaration], { location: worktree, files: [
    [global, '{"openrouter":{"keyFile":null,"managementKeyFile":""},"azure":{"subscriptionId":""}}'],
    [path, '{"azure":{"scope":"subscriptions/explicit","subscriptionId":"explicit"},"unknown":true}'],
  ] });
  h.view.init(null, h.cx);
  await h.settle();
  h.click("hj-config-nav-hj-usage");
  h.click("hj-config-scope-project");
  await h.settle();
  const row = (key) => h.strings(h.byId(`hj-config-row-${key}`));
  assert.ok(row("openrouter.keyFile").includes("~/.config/sops-nix/secrets/rendered/env/OPENROUTER_API_KEY.env"));
  assert.ok(row("openrouter.managementKeyFile").includes("None · Week uses Monday–Sunday UTC"));
  assert.ok(row("azure.subscriptionId").includes("Global: From credentials file or az account"));
  assert.ok(row("azure.scope").includes("Default: From credentials file or subscription"));
  assert.equal(h.inputNode("azure.scope").props.input.value(), "subscriptions/explicit");
  assert.deepEqual(h.writes, []);
  h.click("hj-config-reset-azure.scope");
  await h.settle();
  assert.equal(h.inputNode("azure.scope").props.input.value(), "");
  assert.equal(h.inputNode("azure.scope").props.input.placeholder, "From credentials file or subscription");
  assert.deepEqual(JSON.parse(h.fs.get(path)), { azure: { subscriptionId: "explicit" }, unknown: true });
});

async function openTeam(h, project = true) {
  h.view.init(null, h.cx);
  await h.settle();
  h.click("hj-config-nav-hj-team");
  await h.settle();
  if (project) {
    h.click("hj-config-init-switch");
    await h.settle();
  }
}

const teamAction = "project-overlays";
const teamBin = "hc-team";
const teamFile = ["/case-home/.herdr/hj-team/_config.json", '{"hcTeamBin":"~/bin/hc-team","presetTimeoutMs":9234}'];

function presetResult(overlays) {
  return { code: 0, stdout: JSON.stringify({ presets: Object.entries(overlays).map(([id, overlay]) => ({ id, name: id, overlay })) }) };
}

test("Team Init Actions list existing overrides only and refresh after updating in the pinned worktree", async () => {
  const notReady = { state: "none" }, stale = { state: "docs", outdated: true }, ready = { state: "docs", outdated: false };
  const overlays = { missing: notReady, stale, done: ready };
  const project = { state: "docs", outdated: false };
  const cli = [];
  const h = harness({}, [HJ_CONFIG.settings, teamDeclaration], { location: worktree, files: [teamFile],
    onExec(command, args, options) {
      if (command === "git" && args[2] === "rev-parse") return { code: 0, stdout: `${worktree}\n` };
      if (command === "git" && args[2] === "check-ignore") return { code: 1 };
      if (command !== teamBin) return;
      cli.push([args, options.timeout]);
      if (args[0] === "preset") return presetResult(overlays);
      overlays[args[1]] = project;
      return { code: 0 };
    },
  });
  await openTeam(h, false);
  assert.ok(h.strings().includes("Init Actions create Project Data inside main."));
  assert.equal(cli.length, 0);
  h.move("/other-open-pane");
  h.click("hj-config-init-switch");
  await h.settle();
  assert.deepEqual(cli, [[["preset", "list", "--cwd", worktree, "--json"], 8_000]]);
  const row = (id) => h.strings(h.byId(`hj-config-init-target-${teamAction}-${id}`));
  assert.equal(h.byId(`hj-config-init-target-${teamAction}-missing`), undefined, "a preset without an override uses the global preset");
  assert.ok(row("stale").includes("Update available"));
  assert.ok(row("done").includes("Ready"));
  assert.equal(h.byId(`hj-config-init-run-${teamAction}-done`), undefined);
  assert.equal(h.byId(`hj-config-init-agent-${teamAction}-done`), undefined);
  assert.equal(h.byId(`hj-config-init-agent-${teamAction}-stale`).props.disabled, true);
  assert.ok(h.strings().includes(`${worktree}/docs/agent-presets/`));
  assert.ok(h.strings().includes("docs/agent-presets/ is not ignored by Git. Check these files before committing."));
  assert.ok(h.commands.some((args) => args.join(" ") === `git -C ${worktree} check-ignore --quiet -- docs/agent-presets/`));

  h.click(`hj-config-init-run-${teamAction}-stale`);
  await h.settle();
  assert.deepEqual(cli.slice(1), [[["update-project", "stale", "--cwd", worktree], 8_000], cli[0]]);
  assert.ok(row("stale").includes("Ready"));
  assert.equal(h.byId(`hj-config-init-run-${teamAction}-stale`), undefined);
  assert.ok(h.strings().includes("Updated stale."));
  assert.ok(h.strings().includes("2 of 2 ready"));
  assert.deepEqual(h.writes, []);
  assert.deepEqual(h.sharedWrites, []);
});

test("an in-flight Team Init stays locked across tabs and refreshes once when visible again", async () => {
  for (const returnBeforeCompletion of [true, false]) {
    const started = Promise.withResolvers();
    const release = Promise.withResolvers();
    let ready = false, lists = 0, runs = 0;
    const h = harness({}, [HJ_CONFIG.settings, teamDeclaration], { location: worktree,
      onExec(cmd, args) {
        if (cmd !== "hc-team") return;
        if (args[0] === "preset") {
          lists++;
          return presetResult({ target: { state: "docs", outdated: !ready } });
        }
        runs++;
        started.resolve();
        return release.promise.then(() => { ready = true; return { code: 0 }; });
      },
    });
    await openTeam(h);
    const runButton = `hj-config-init-run-${teamAction}-target`;
    const showTeam = async () => { h.click("hj-config-nav-hj-team"); await h.settle(); };
    assert.equal(lists, 1);
    h.click(runButton);
    const running = h.takeJob();
    await started.promise;
    h.click("hj-config-nav-hj-config");
    await h.settle();
    if (returnBeforeCompletion) {
      await showTeam();
      assert.equal(h.byId(runButton).props.disabled, true);
      assert.ok(h.strings(h.byId(runButton)).includes("Running…"));
      h.click(runButton);
      assert.equal(runs, 1);
    }
    assert.equal(lists, 1, "no extra target lookup before completion");
    release.resolve();
    await running;
    await h.settle();
    if (!returnBeforeCompletion) {
      assert.equal(lists, 1, "off-screen completion does not fetch targets");
      await showTeam();
    }
    assert.equal(lists, 2, "exactly one fresh lookup after init");
    assert.equal(runs, 1);
    assert.equal(h.byId(runButton), undefined);
    assert.ok(h.strings(h.byId(`hj-config-init-target-${teamAction}-target`)).includes("Ready"));
  }
});

test("Run init and Ask agent refuse a pinned worktree replaced by another Git repository", async () => {
  const opening = { address: "t1", cwd: worktree, state: "live", program: { agent: true } };
  let root = repo;
  const cli = [];
  const h = harness({}, [HJ_CONFIG.settings, teamDeclaration], { location: worktree, agent: opening.address, liveTerminals: [opening],
    onExec(cmd, args) {
      if (cmd === "git" && args[1] === worktree && args[2] === "-c") return { code: 0, stdout: [root, "", "0"].join("\0") };
      if (cmd === "hc-team") {
        cli.push(args[0]);
        return presetResult({ target: { state: "docs", outdated: true } });
      }
    },
  });
  await openTeam(h);
  root = worktree;
  for (const action of ["run", "agent"]) {
    h.click(`hj-config-init-${action}-${teamAction}-target`);
    await h.settle();
    assert.ok(h.strings().some((copy) => copy.includes("The pinned Git Project is no longer writable.")));
  }
  assert.deepEqual(cli, ["preset"], "neither write action ran in the replacement repo");
  assert.deepEqual(h.sends, []);
  assert.equal(h.commands.filter((args) => args[0] === "git" && args[2] === worktree && args[3] === "-c").length, 3,
    "cold lookup and both write actions probe the pinned cwd");
});

test("Team Init Actions send once to the opening agent, not the newly focused one", async () => {
  const opening = { address: "t1", cwd: repo, state: "live", program: { agent: true, name: "Pi" } };
  const h = harness({}, [HJ_CONFIG.settings, teamDeclaration], { location: worktree, agent: opening.address, liveTerminals: [opening],
    onExec(cmd, args) { if (cmd === "hc-team" && args[0] === "preset") return presetResult({ target: { state: "docs", outdated: true } }); },
  });
  h.view.init(null, h.cx);
  h.focusAgent("t2");
  await h.settle();
  h.click("hj-config-nav-hj-team");
  await h.settle();
  h.click("hj-config-init-switch");
  await h.settle();
  const button = `hj-config-init-agent-${teamAction}-target`;
  assert.equal(h.byId(button).props.disabled, false);
  h.click(button);
  h.click(button);
  await h.settle();
  assert.equal(h.sends.length, 1);
  assert.deepEqual([...h.sends[0].slice(0, 2)], ["send", opening.address]);
  assert.ok(h.sends[0][2].includes(worktree));
  assert.ok(h.sends[0][2].includes("hc-team overlay save"));
  assert.ok(h.strings().includes("Sent setup prompt to Pi (t1). Click Refresh when done."));
  assert.equal(h.commands.filter(([cmd]) => cmd === "hc-team").length, 1, "agent work is not polled");

  opening.cwd = "/different-repo";
  assert.equal(h.byId(button).props.disabled, true, "a moved agent is disabled before clicking");
  h.click(button);
  await h.settle();
  assert.equal(h.sends.length, 1);
  assert.ok(h.strings().includes("Couldn't send prompt: The pinned agent has left its verified folder. Click Refresh."));

  opening.cwd = worktree;
  assert.equal(h.byId(button).props.disabled, true, "a new folder must be validated before sending");
  h.click(`hj-config-init-refresh-${teamAction}`);
  await h.settle();
  assert.equal(h.byId(button).props.disabled, false, "Refresh validates the same agent in another worktree");
  opening.state = "closed";
  assert.equal(h.byId(button).props.disabled, true, "an exited agent is disabled before clicking");
});

test("an opening agent in another Git root cannot receive an Init Action", async () => {
  const opening = { address: "t1", cwd: "/different-repo", state: "live", program: { agent: true } };
  const h = harness({}, [HJ_CONFIG.settings, teamDeclaration], { location: worktree, agent: opening.address, liveTerminals: [opening],
    onExec(cmd, args) {
      if (cmd === "git" && args[1] === opening.cwd) return { code: 0, stdout: `${opening.cwd}\0\0${0}` };
      if (cmd === "hc-team") return presetResult({ target: { state: "docs", outdated: true } });
    },
  });
  await openTeam(h);
  const button = `hj-config-init-agent-${teamAction}-target`;
  assert.equal(h.byId(button).props.disabled, true);
  h.click(button);
  await h.settle();
  assert.deepEqual(h.sends, []);
});

test("Init Action target errors retain the explanation and can be retried", async () => {
  let reads = 0;
  const h = harness({}, [HJ_CONFIG.settings, teamDeclaration], { location: worktree,
    onExec(cmd, args) {
      if (cmd === "git" && args[2] === "rev-parse") return { code: 0, stdout: `${worktree}\n` };
      if (cmd === "git" && args[2] === "check-ignore") return { code: 0 };
      if (cmd !== "hc-team") return;
      if (++reads === 1) return { code: 1, stderr: "preset storage unavailable" };
      return presetResult({});
    },
  });
  await openTeam(h);
  assert.ok(h.strings().includes("Couldn't load targets: preset storage unavailable"));
  assert.ok(!h.strings().some((copy) => copy.includes("not ignored by Git")));
  h.click(`hj-config-init-retry-${teamAction}`);
  await h.settle();
  assert.equal(h.byId(`hj-config-init-retry-${teamAction}`), undefined);
  assert.ok(h.strings().includes("No targets available for this Mod."));
});

test("Init Actions do not call out from remote, tracked or non-Git contexts", async () => {
  for (const [location, machine, tracked, copy] of [
    [worktree, "server", false, 'Init Actions are unavailable on remote machine "server".'],
    [worktree, null, true, "Init Actions are unavailable because .herdr/ is tracked by Git."],
    ["/non-git", null, false, "Open Mod Configs from a Git Project to run Init Actions."],
  ]) {
    const h = harness({}, [HJ_CONFIG.settings, teamDeclaration], { location, machine, tracked });
    await openTeam(h, false);
    assert.ok(h.strings().includes(copy));
    assert.equal(h.byId("hj-config-init-switch"), undefined);
    if (location === worktree) {
      h.click("hj-config-scope-project");
      await h.settle();
    }
    assert.equal(h.byId(`hj-config-init-refresh-${teamAction}`), undefined);
    assert.ok(!h.commands.some(([command]) => command === "hc-team"));
    assert.deepEqual(h.sends, []);
  }
});

test("an empty generated registry has no fake settings or file operations", async () => {
  const h = harness({}, []);
  h.view.init(null, h.cx);
  await h.settle();
  assert.ok(h.strings().includes("No Mods have registered Mod Settings."));
  assert.deepEqual(h.reads, []);
  assert.deepEqual(h.inputs, []);
});
