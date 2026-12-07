import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { runInNewContext } from "node:vm";
import { fileIcon } from "../../herdr/lib/file-icons.js";
import { createModConfig, SETTINGS_REV } from "../../herdr/lib/mod-config.js";
import { projectLocation } from "../../herdr/lib/mod-project.js";
import { defaultsOf } from "../../herdr/lib/mod-settings.js";
import declaration from "../../herdr/hj-files/settings.js";
import { shownIn } from "../../herdr/lib/shown.js";

const source = await readFile(new URL("../../herdr/hj-files/main.js", import.meta.url), "utf8");
const cwd = "/repo";

function harness({ read = async () => "const x = 1;\n", font = "monospace", platform = "macos" } = {}) {
  const byId = new Map(), jobs = [], editorEvents = [];
  let notifies = 0, stops = 0;
  const cx = {
    timer: { after: () => ({ cancel() {} }) },
    notify() { notifies++; },
    stop_propagation() { stops++; },
    spawn(fn) { jobs.push(fn(cx)); },
  };
  function element() {
    const el = new Proxy({ events: {}, mouseDown: new Map() }, {
      get(target, method) {
        if (method in target) return target[method];
        if (method === "id") return (id) => { byId.set(id, el); return el; };
        if (method === "when") return (condition, fn) => condition ? fn(el) : el;
        if (method === "on_mouse_down") return (button, handler) => {
          target.mouseDown.set(button, handler);
          target.events.on_mouse_down = handler;
          return el;
        };
        if (typeof method === "string" && method.startsWith("on_")) return (...args) => {
          target.events[method] = args.at(-1);
          return el;
        };
        return () => el;
      },
    });
    return el;
  }
  const host = {
    View: class {},
    div: element, svg: element, h_flex: element, v_flex: element,
    Editor: { new: element },
    EditorState: {
      new(opts) {
        const state = {
          opts,
          blur() { editorEvents.push("blur"); },
          release() { editorEvents.push("release"); return true; },
        };
        return state;
      },
    },
    fileIcon, SETTINGS_REV, projectLocation, defaultsOf, declaration, shownIn,
    createModConfig: () => ({
      mount() {}, unmount() {}, wake() {}, isCurrent: () => true,
    }),
    spaces: () => [{ id: "s1", active: true, folder: cwd, machine: null }],
    panes: () => [{ pane: "p1", cwd }],
    focused: () => ({ space: "s1", pane: "p1", cwd }),
    layout: () => ({ id: "files", mod: "hj-files" }),
    home: () => "/home/tester",
    checking: () => false,
    theme: () => ({}),
    settings: () => ({ font_family: font, zoom: 1 }),
    window: () => ({ platform, active: true }),
    shared: () => null,
    watchFolder: () => Object.assign(new Promise(() => {}), { cancel() {} }),
    openOverlay() {},
    exec: async () => ({ code: 0, stdout: "", stderr: "" }),
    readTextFile: read,
  };
  const { Files, key } = runInNewContext(
    source.replace(/^import .*;\n/gm, "").replace("export default class ", "class ") + "\n({ Files, key })",
    host,
    { filename: "hj-files/main.js" },
  );
  const files = new Files();
  const context = { key: key(), cwd, on: null };
  Object.assign(files, {
    root: cwd, on: null, context, saved: new Map(), folders: new Set(), pending: new Set(), marks: {},
    entries: new Map([["", [{ name: "main.js", dir: false, icon: fileIcon("main.js") }]]]),
    stale: false, loading: false, pollTimer: { cancel() {} },
  });
  return {
    files, cx, byId, editorEvents,
    get notifies() { return notifies; },
    get stops() { return stops; },
    render() { byId.clear(); return files.render(cx); },
    async settle() { while (jobs.length) await jobs.shift(); },
  };
}

test("Markdown previews avoid Geist Mono punctuation ligatures without changing copyable source", async () => {
  const value = "### Web QA overlay\n\n  - **note** ~~example~~ …\n\n```js\nx => x ?? 0\n```\n";
  for (const [platform, path, language, font] of [
    ["macos", "README.md", "md", "Menlo"],
    ["windows", "README.MD", "md", "Consolas"],
    ["linux", "README.markdown", "markdown", "DejaVu Sans Mono"],
  ]) {
    const h = harness({ read: async () => value, font: "Geist Mono", platform });
    h.files.show(path, h.cx);
    await h.settle();
    assert.equal(h.files.code.opts.font_family, font, path);
    assert.equal(h.files.code.opts.language, language, path);
    assert.equal(h.files.code.opts.readonly, true, path);
    assert.equal(h.files.code.opts.value, value, path);
  }
});

test("the configured font is retained outside Geist Mono Markdown previews", async () => {
  for (const [path, font] of [["main.js", "Geist Mono"], ["README.md", "monospace"]]) {
    const h = harness({ font });
    h.files.show(path, h.cx);
    await h.settle();
    assert.equal(h.files.code.opts.font_family, font);
  }
});

test("mouse back button returns from file preview to the file list", async () => {
  const h = harness();
  h.render();
  assert.ok(h.byId.has("files-tree"));
  assert.equal(h.byId.get("files").mouseDown.has("back"), false);

  h.byId.get("file-main.js").events.on_click({}, h.cx);
  await h.settle();
  assert.equal(h.files.file, "main.js");
  assert.ok(h.files.code);

  h.render();
  assert.equal(h.byId.has("files-tree"), false);
  const backHandler = h.byId.get("files").mouseDown.get("back");
  assert.equal(typeof backHandler, "function");

  const notifiesBefore = h.notifies;
  backHandler({ button: "back" }, h.cx);
  assert.equal(h.stops, 1);
  assert.equal(h.notifies, notifiesBefore + 1);
  assert.equal(h.files.file, null);
  assert.equal(h.files.code, null);
  assert.deepEqual(h.editorEvents, ["blur", "release"]);

  h.render();
  assert.ok(h.byId.has("files-tree"));
  assert.equal(h.byId.has("files-back"), false);
  assert.equal(h.byId.get("files").mouseDown.has("back"), false);
});

test("mouse back while a file is still loading cancels preview before read resolves", async () => {
  let finishRead;
  const h = harness({ read: () => new Promise((resolve) => { finishRead = resolve; }) });
  h.render();

  h.byId.get("file-main.js").events.on_click({}, h.cx);
  assert.equal(h.files.file, "main.js");

  h.render();
  const backHandler = h.byId.get("files").mouseDown.get("back");
  assert.equal(typeof backHandler, "function");

  backHandler({ button: "back" }, h.cx);
  assert.equal(h.files.file, null);

  finishRead("late content");
  await h.settle();
  assert.equal(h.files.file, null);
  assert.equal(h.files.code, null);
});
