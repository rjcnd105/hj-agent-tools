import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { runInNewContext } from "node:vm";

const source = await readFile(new URL("../../herdr/hj-pane/main.js", import.meta.url), "utf8");

test("Pane headers and sub-agent seams follow the live theme and clear legacy frames", async () => {
  const dark = { accent: "#7799ee", muted: "#78808c", border: "#30343e" };
  const light = { accent: "#3160ac", muted: "#575c62", border: "#c4c7cd" };
  const panes = [{ pane: "p1", terminal: "t1", focused: false }, { pane: "p2", terminal: "t0", focused: false }];
  const terminals = [{ address: "t1", parent: "t0" }, { address: "t2", parent: "t0" }, { address: "t0" }];
  const block = (terminal) => ({ type: "block", content: { terminal } });
  const group = { type: "row", children: [block("t1"), block("t2")],
    border: { width: 1, color: "#33435a" }, focus: { border: { width: 1, color: "#5878a6" } } };
  const document = { type: "row", children: [group, block("t0")] };
  let value = { spaces: [{ tabs: [{ root: document }] }] };
  let theme = dark, pane = "p1", now = 1_000;
  const writes = [], timers = [];
  const cx = { timer: { after(_ms, callback) { timers.push(callback); } } };
  function element() {
    const state = {};
    const el = new Proxy(state, { get(target, key) {
      if (key === "when") return (ok, fn) => ok ? fn(el) : el;
      if (key === "border_color") return (value) => { target.line = value; return el; };
      if (key === "line") return target.line;
      return () => el;
    } });
    return el;
  }
  const { Pane, writeSeams } = runInNewContext(source.replace(/^import [^;]*;\n/gm, "").replace("export default class", "class") + "\n({ Pane, writeSeams })", {
    View: class {}, div: element, svg: element, h_flex: element,
    checking: () => false, panes: () => panes, terminals: () => terminals,
    props: () => ({ pane }), layout: () => ({ content: { tab: "active", pane: { border: { width: 0 } } } }),
    theme: () => theme, home: () => "/home/test", Date: { now: () => now },
    async exec(_cmd, args) {
      const { method, params } = JSON.parse(args.at(-1));
      if (method === "doc.set") { value = params.value; writes.push(value); }
      return { stdout: JSON.stringify({ result: { value, version: 1 } }) };
    },
  });
  const view = new Pane();
  view.init(null, cx);
  assert.equal(view.render(cx).line, dark.accent + "80");
  panes[0].focused = true;
  assert.equal(view.render(cx).line, dark.accent);
  pane = "p2";
  assert.equal(view.render(cx).line, dark.border);
  panes[1].focused = true;
  assert.equal(view.render(cx).line, dark.muted);
  assert.equal(writes.length, 0, "render only schedules a sweep");
  await writeSeams();
  const root = () => value.spaces[0].tabs[0].root;
  const sub = () => root().children[0];
  assert.equal(root().divider.color, "border");
  assert.equal(sub().divider.color, dark.accent + "80");
  assert.equal(sub().border, undefined);
  assert.equal(sub().focus, undefined);

  now += 200;
  theme = light;
  pane = "p1";
  panes[0].focused = false;
  assert.equal(view.render(cx).line, light.accent + "80");
  assert.equal(timers.length, 2, "a changed palette queues another sweep");
  await writeSeams();
  assert.equal(sub().divider.color, light.accent + "80");
  await writeSeams();
  assert.equal(writes.length, 2, "an unchanged theme does not rewrite the seams");
});

test("Pane header prefers a live hc.team.parent label over process parent", async () => {
  const dark = { accent: "#7799ee", muted: "#78808c", border: "#30343e", background: "#111", foreground: "#eee", dim: "#888" };
  const panes = [{ pane: "p1", terminal: "t1", focused: false }];
  const terminals = [
    { address: "t26r", state: "live" },
    { address: "t33t", state: "live" },
    { address: "t1", state: "live", parent: "t26r", labels: { "hc.team.parent": "t33t" } },
  ];
  const texts = [];
  function element() {
    const el = new Proxy({}, { get(_target, key) {
      if (key === "when") return (ok, fn) => ok ? fn(el) : el;
      if (key === "child") return (v) => { if (typeof v === "string") texts.push(v); return el; };
      return () => el;
    } });
    return el;
  }
  const { Pane } = runInNewContext(source.replace(/^import [^;]*;\n/gm, "").replace("export default class", "class") + "\n({ Pane })", {
    View: class {}, div: element, svg: element, h_flex: element,
    checking: () => true, panes: () => panes, terminals: () => terminals,
    props: () => ({ pane: "p1" }), layout: () => ({ content: { tab: "active", pane: { border: { width: 0 } } } }),
    theme: () => dark, home: () => "/home/test", Date: { now: () => 1_000 },
  });
  const view = new Pane();
  view.init(null, { timer: { after() {} } });
  view.render({ timer: { after() {} } });
  assert.ok(texts.includes("t33t"), `expected live hc.team.parent t33t in header texts: ${JSON.stringify(texts)}`);
  assert.ok(!texts.includes("t26r"), `did not expect stale process parent t26r in header texts: ${JSON.stringify(texts)}`);
});
