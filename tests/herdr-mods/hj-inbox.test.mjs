import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { runInNewContext } from "node:vm";
import * as model from "../../herdr/hj-inbox/model.js";
import * as decisions from "../../herdr/lib/decision-card.js";
import { createDecisionInbox } from "../../herdr/lib/decision-inbox.js";
import * as deliveryModel from "../../herdr/lib/agent-delivery.js";
import * as artifactLinks from "../../herdr/hj-artifacts/links.js";
import { createModConfig, normalizeDir, SETTINGS_REV } from "../../herdr/lib/mod-config.js";
import declaration from "../../herdr/hj-artifacts/settings.js";

const read = file => readFile(new URL(file, import.meta.url), "utf8");
const { cards } = JSON.parse(await read("../fixtures/decision-cards.json"));
const [ade, answered, action, form] = cards;
const proceed = { ...answered, answer: null, state: "open" };
const mod = JSON.parse(await read("../../herdr/hj-inbox/mod.json"));

// Use the actual view, renderer, card selectors and watched client. Only the host,
// delivery service and two CLI stores are fakes. No app settings or data are read.
async function windowFor(initial = cards, props = { role: "inbox", overlay: "win" }, tree = {}) {
  const nodes = new Map(), store = new Map(), pending = new Set(), timers = [], watchers = [];
  const opened = [], closed = [], runs = [], calls = [], outputs = [], adopters = [];
  let focus = 0, data = initial.slice(), failure = null, dispatch;
  const element = id => {
    const node = { children: [] };
    if (id) nodes.set(id, node);
    const proxy = new Proxy({}, { get(_target, key) {
      return (...args) => {
        if (key === "id") nodes.set(args[0], node);
        if (key === "border_1") node.border = true;
        if (key === "w") node.width = args[0];
        if (key === "size") node.size = args[0];
        if (key === "overflow_y_scrollbar") node.scrollY = true;
        if (key === "child" && typeof args[0] === "string") nodes.set("text:" + args[0], node);
        if (key === "when" && args[0]) args[1](proxy);
        if (key === "on_click") node.click = args[0];
        if (key === "on_mouse_down" && args[0] === "back") node.back = args[1];
        if (key === "on_mouse_down" && args[0] === "left") node.press = args[1];
        if (key === "on_mouse_down_out") node.outside = args[0];
        if (["content", "left", "top", "anchor"].includes(key)) node[key] = args[0];
        if (key === "tooltip" || key === "accessibility_label") node[key] = args[0];
        if (key === "child") node.children.push(args[0]);
        if (key === "children") node.children.push(...args[0]);
        return proxy;
      };
    } });
    return proxy;
  };
  const urls = [];
  const cx = {
    open_url: url => urls.push(url),
    notify() {}, stop_propagation() {}, focus_handle: () => ({ focus() { focus++; } }),
    timer: { after(ms, fn) { const timer = { ms, fn, cancel() { this.canceled = true; } }; timers.push(timer); return timer; } },
    spawn(fn) {
      const job = Promise.resolve().then(() => {
        const before = dispatch;
        const result = fn(cx);
        // A command subscription lasts as long as its view, not one flush.
        if (dispatch === before) return result;
      });
      pending.add(job);
      job.then(() => pending.delete(job));
    },
  };
  class InputState {
    static new() { return new InputState(); }
    on(event, callback) { this[event] = callback; }
    set_value(text) { this.text = text; }
    value() { return this.text ?? ""; }
    release() { this.released = true; }
    focus() { this.focused = true; }
  }
  const agent = { ...ade.recipient, state: "live", status: "idle", program: { agent: true } };
  const agents = [agent];
  const deps = {
    ...model, ...decisions, ...deliveryModel, ...artifactLinks, createDecisionInbox, createModConfig, normalizeDir, SETTINGS_REV, declaration,
    View: class {}, Button: { new: element }, Popup: { new: element }, div: element, v_flex: element, h_flex: element, InputState,
    Input: { new: () => element() }, ScrollHandle: { new: () => ({ scroll_to_item() {} }) },
    nextCommand: () => new Promise(resolve => { dispatch = resolve; }),
    layout: () => tree, svg: path => element(path), props: () => props, checking: () => false, theme: () => ({}), home: () => "/test",
    machines: () => [{ name: "off", layout: "unavailable" }], window: () => ({ platform: "macos" }),
    terminals: () => agents, panes: () => [{ terminal: agent.address }],
    async hc(argv) {
      calls.push(["hc", ...argv]);
      return failure ? { code: 1, stderr: failure } : { code: 0, stdout: '{"started":true}' };
    },
    readTextFile: async () => JSON.stringify({ store: "/reports", cli: "/ade" }),
    setShared: (key, value) => store.set(key, value), shared: key => store.get(key),
    openOverlay: p => opened.push(structuredClone(p)), closeOverlay: id => closed.push(id),
    run: (command, args) => runs.push([command, structuredClone(args)]),
    watchFolder(dir) {
      const watch = Promise.resolve([]);
      watch.cancel = () => { watch.canceled = true; };
      watchers.push({ dir, watch });
      return watch;
    },
    createDecisionDeliveries() {
      const make = () => ({
        service: { noticeFolder: () => "/notices" }, adopt(location) { adopters.push(location.store); },
        sync() {}, read: () => ({}), stop() {}, send(...args) { outputs.push(args); },
        async sendAndWait(...args) { outputs.push(args); },
      });
      return { ade: make(), "hj-team": make() };
    },
    async exec(bin, argv) {
      calls.push([bin, ...argv]);
      if (bin === "/bin/realpath") return { code: 0, stdout: argv.at(-1).endsWith("/escape.md") ? "/tmp/escape.md" : argv.at(-1) };
      if (bin === "/usr/bin/stat") {
        const file = argv.at(-1);
        if (file.endsWith("/broken.md")) return { code: 1 };
        return { code: 0, stdout: file.endsWith("/folder.md") ? "Directory|40755" :
          file.endsWith("/executable.md") ? "Regular File|100755" : "Regular File|100644" };
      }
      if (bin === "/usr/bin/open") return { code: 0 };
      if (bin === "which") return { code: 0, stdout: "/hj-team" };
      const owner = bin === "/ade" ? "ade" : "hj-team";
      const args = bin === "/ade" ? argv.slice(2) : argv;
      if (args[1] === "list") return { code: 0, stdout: JSON.stringify({ v: 1, cards: data.filter(c => c.owner === owner) }) };
      if (failure) return { code: 1, stderr: failure };
      const id = "report.answer";
      const key = owner === "ade" ? `ade:${args[2]}` : `hc:${args[4]}:${args[2]}`;
      data = data.filter(c => c.key !== key);
      return { code: 0, stdout: JSON.stringify({ delivery_id: id, already: false }) };
    },
  };
  for (const [file, name] of [["lib/decision-view", "renderDecisionCard"], ["hj-inbox/view", "InboxView"], ["hj-inbox/main", "Inbox"]]) {
    const src = await read(`../../herdr/${file}.js`);
    deps[name] = runInNewContext(src.replace(/^import [^;]*;\n/gm, "").replace(/^export (default )?/gm, "") + `\n${name}`, { ...deps }, { filename: file });
  }
  const inbox = new deps.Inbox();
  const render = () => { nodes.clear(); inbox.render(cx); };
  const flush = async () => { while (pending.size) await Promise.all([...pending]); render(); };
  inbox.init(null, cx);
  render();
  await flush();
  return {
    inbox, nodes, calls, closed, opened, runs, store, urls, agents, outputs, adopters, timers, watchers, flush, render, cx,
    focus: () => focus, fail: error => { failure = error; },
    async command(name) { dispatch(name); await new Promise(resolve => setImmediate(resolve)); render(); },
    click(id) { assert.ok(nodes.has(id), id); nodes.get(id).click({}, cx); render(); },
    key(keystroke, is_held = false) { inbox.key({ keystroke, is_held }, cx); render(); },
    async refresh(next) { data = next; await inbox.view.client.load(cx); render(); },
  };
}

test("palette launcher closes once, opens one focusable window and starts no client", async () => {
  assert.deepEqual(mod.overlay, { kind: "popup", width: 1, height: 1, frame: "none" });
  assert.equal(mod.palette[0].title, "요청함");
  const ui = await windowFor([], { overlay: "popup" });
  ui.render();
  assert.deepEqual(ui.closed, ["popup"]);
  assert.deepEqual(ui.opened, [{ mod: "hj-inbox", kind: "window", key: "hj-inbox", width: 0.74, height: 0.72, props: { role: "inbox" } }]);
  assert.deepEqual(ui.calls, []);
});

test("group order, newest first, folded snoozes and revised questions use the common triage keys", () => {
  const older = { ...ade, key: "ade:old:block", created_ms: ade.created_ms - 1 };
  const triage = { [decisions.triageKey(ade)]: { until: 500, seen: true } };
  const data = [older, form, action, proceed, ade];
  const before = decisions.groupCards(data, triage, 499);
  const rows = model.inboxRows(before, false, false);
  assert.deepEqual(rows.filter(r => r.label).map(r => r.label), ["막힌 결정", "권고안으로 진행 중", "폼·조치", "미룬 항목"]);
  assert.deepEqual(model.selection(rows).cards, [older, proceed, form, action]);
  assert.equal(model.inboxRows(before, false, true).at(-1).card, ade);
  assert.deepEqual(decisions.groupCards(data, triage, 500).hold, [ade, older]);
  assert.equal(decisions.isUnread(ade, triage), false);
  assert.equal(decisions.isUnread({ ...ade, rev: "new" }, triage), true);
  assert.equal(model.sourceLabel(ade), "shop · planner");
  assert.equal(model.stateLabel(answered, "outbox"), "전달 대기");
});

test("keyboard and pointer share a preview; Enter answers once and advances without resubmitting", async () => {
  const ui = await windowFor([ade, proceed, action]);
  assert.ok(ui.focus() > 0);
  assert.equal(ui.inbox.cursor, ade.key);
  assert.deepEqual(ui.adopters, ["/reports", "hj-team", "/reports", "hj-team"]);
  assert.equal(ui.calls.length, 5);
  for (let i = 0; i < 10; i++) ui.render();
  ui.key("j");
  assert.equal(ui.inbox.cursor, proceed.key);
  ui.key("up");
  ui.key("2");
  assert.equal(ui.inbox.view.draft.choice, "1");
  assert.equal(ui.calls.length, 5, "idle redraws and previews start zero processes");
  ui.key("escape");
  assert.equal(ui.inbox.view.draft, null);
  assert.deepEqual(ui.closed, []);
  ui.click(`full-${ade.key}-option-0`);
  ui.key("enter");
  ui.key("enter");
  await ui.flush();
  assert.equal(ui.calls.filter(args => args.includes("answer")).length, 1);
  assert.deepEqual(ui.calls[5].slice(-5), ["--rev", ade.rev, "--json", "--choice", "0"]);
  assert.equal(ui.outputs.length, 1);
  assert.equal(ui.inbox.cursor, proceed.key);
  ui.key("r");
  const input = ui.inbox.view.draft.input;
  ui.key("j");
  assert.equal(ui.inbox.cursor, proceed.key, "typing does not select a new card");
  ui.key("escape");
  assert.ok(input.released);
  ui.key("escape", true);
  assert.deepEqual(ui.closed, []);
  ui.key("escape");
  assert.deepEqual(ui.closed, ["win"]);
});

test("바로가기 changes only chat focus, preserving unread state and the selected option", async () => {
  const ui = await windowFor([ade]);
  const before = ui.calls.length, id = `full-${ade.key}-jump`;
  assert.ok(ui.nodes.has("text:바로가기"));
  ui.click(id);
  assert.equal(ui.inbox.view.snapshot.counts.unread, 1);
  ui.key("1");
  const preview = ui.inbox.view.draft;
  ui.click(id);
  await ui.flush();
  assert.equal(ui.inbox.view.draft, preview);
  assert.ok(ui.inbox.focusTimer.canceled);
  assert.deepEqual(ui.runs, Array(2).fill(["agent.focus", { terminal: ade.recipient.address }]));
  assert.equal(ui.calls.length, before);
  assert.equal(ui.outputs.length, 0);
});

test("바로가기 targets the asking role rather than the PO and never follows an address to a replacement", async () => {
  const ui = await windowFor([proceed]);
  const id = `full-${proceed.key}-jump`;
  ui.agents.push({ ...ui.agents[0], ...proceed.recipient });
  ui.render();
  assert.ok(!ui.nodes.get(id).click);
  const role = { ...ui.agents[0], address: "tdev", machine: "remote", created_ms: proceed.created_ms - 1,
    labels: { "hc.team.run": proceed.source.run, "hc.team.role": proceed.source.from } };
  ui.agents.push(role);
  ui.render();
  ui.click(id);
  assert.deepEqual(ui.runs, [["agent.focus", { terminal: "remote/tdev" }]]);
  role.created_ms = proceed.created_ms + 1;
  ui.click(id);
  assert.equal(ui.runs.length, 1);
  assert.ok(!ui.nodes.get(id).click);
  assert.ok(!ui.inbox.view.draft && !ui.inbox.view.contactPicker);
});

for (const activate of ["button", "r"]) {
  test("direct reply " + activate + " focuses only the matching live chat with no send or submission", async () => {
    const recipient = { ...ade.recipient, machine: "remote" };
    const card = { ...ade, recipient };
    const ui = await windowFor([card]);
    ui.agents.push({ ...ui.agents[0], ...recipient, status: "done" });
    const before = ui.calls.length;
    if (activate === "button") ui.click(`full-${card.key}-reply`);
    else ui.key("r");
    await ui.flush();
    assert.deepEqual(ui.runs, [["agent.focus", { terminal: "remote/" + recipient.address }]]);
    assert.ok(!ui.nodes.has(`full-${card.key}-reply-popup`));
    assert.ok(!ui.inbox.view.draft);
    assert.ok(ui.inbox.focusTimer.canceled, "deferred focus cannot steal the cursor back");
    assert.equal(ui.calls.length, before);
    assert.equal(ui.outputs.length, 0);
    assert.equal(ui.inbox.view.snapshot.counts.open, 1);
  });
}

test("an ended, recycled, offline or shell terminal leaves a local answer editor", async () => {
  for (const change of [{ state: "finished" }, { created_ms: 42 }, { machine: "off" }, { program: { shell: true } }]) {
    const card = change.machine ? { ...ade, recipient: { ...ade.recipient, machine: "off" } } : ade;
    const ui = await windowFor([card]);
    Object.assign(ui.agents[0], change);
    ui.click(`full-${card.key}-reply`);
    assert.ok(ui.nodes.has(`full-${card.key}-reply-popup`));
    assert.ok(ui.nodes.has("text:에이전트 연결 없음 · 답변 저장"));
    assert.equal(ui.runs.length, 0);
    assert.equal(ui.outputs.length, 0);
  }
  const ui = await windowFor([ade]);
  ui.agents.length = 0;
  ui.key("r");
  ui.inbox.view.draft.input.text = "나중에 전달";
  ui.click(`full-${ade.key}-submit`);
  await ui.flush();
  assert.ok(ui.calls.some(args => args.includes("answer") && args.includes("--text=나중에 전달")));
  assert.equal(ui.outputs.length, 0);
});

test("failed save preserves input, revised question cancels stale preview; snooze never writes an answer", async () => {
  const ui = await windowFor([ade, proceed, action]);
  ui.agents.length = 0;
  ui.key("r");
  const input = ui.inbox.view.draft.input;
  input.text = "직접 입력";
  ui.fail("stale decision");
  input.submit(null, ui.cx);
  await ui.flush();
  assert.equal(ui.inbox.view.error, "stale decision");
  assert.equal(ui.inbox.view.draft.input.value(), "직접 입력");
  ui.key("escape");
  ui.key("1");
  const changed = { ...ade, rev: "new", question: "변경된 질문" };
  await ui.refresh([changed, proceed]);
  assert.equal(ui.inbox.view.draft, null);
  const before = ui.calls.length;
  ui.key("enter");
  ui.key("s");
  ui.key("1");
  assert.equal(ui.inbox.cursor, proceed.key);
  assert.equal(ui.calls.length, before);
  assert.equal(ui.inbox.view.snapshot.counts.open, 1);
  assert.ok(ui.timers.some(timer => timer.ms > 3500000 && timer.ms <= 3600000));
  ui.click("section-snoozed");
  assert.ok(ui.nodes.has(`item-${ade.key}`));
});

test("opening the initially displayed report marks its revision read even without selecting the row", async () => {
  for (const open of [ui => ui.key("o"), ui => ui.click(`full-${ade.key}-report`)]) {
    const ui = await windowFor([ade]);
    assert.equal(ui.inbox.view.snapshot.counts.unread, 1);
    open(ui);
    assert.equal(ui.inbox.view.snapshot.counts.unread, 0);
    assert.equal(ui.inbox.view.snapshot.counts.open, 1);
    assert.equal(ui.calls.length, 5);
    await ui.refresh([{ ...ade, rev: "changed" }]);
    assert.equal(ui.inbox.view.snapshot.counts.unread, 1);
  }
});

test("detail leaves the outer surface plain and aligns the four ADE impact labels inside options", async () => {
  const ui = await windowFor([ade]);
  for (const key of [null, "1", "2"]) {
    if (key) ui.key(key);
    assert.ok(!ui.nodes.get(`full-${ade.key}-card`).border);
    for (const opt of ade.options) assert.ok(ui.nodes.get(`full-${ade.key}-option-${opt.id}`).border);
    for (const [field, title] of [["gain", "좋아짐"], ["cost", "비용·위험"], ["next", "선택 후"], ["revert", "되돌림"]]) {
      assert.equal(ui.nodes.get("text:" + title)?.width, 58);
      assert.ok(ui.nodes.has("text:" + ade.options[0][field]));
    }
  }
});

for (const mode of ["explain", "terminal"]) {
  test(mode + " sends one card context, never an answer, and keeps the pending choice", async () => {
    const ui = await windowFor([ade]);
    ui.key("1");
    const before = ui.calls.length;
    ui.click(`full-${ade.key}-${mode}`);
    ui.key("t");
    await ui.flush();
    const calls = ui.calls.slice(before);
    assert.equal(calls.length, 1);
    assert.deepEqual(calls[0].slice(0, -1), ["hc", "send", "--json", "--if", "idle", "--", ade.recipient.address]);
    const text = calls[0].at(-1);
    for (const fact of [ade.key, ade.question, ade.options[0].label, ade.options[1].label]) assert.ok(text.includes(fact));
    assert.match(text, mode === "explain" ? /추가 설명/ : /후속 질문/);
    assert.match(text, /승인.*아닙니다/);
    assert.equal(ui.inbox.view.draft.choice, "0");
    assert.deepEqual(ui.runs.at(-1), ["pane.focus", { terminal: ade.recipient.address }]);
    assert.equal(ui.inbox.view.snapshot.counts.open, 1);
  });
}

test("an explanation never goes to a reused terminal, a shell, or a blocked agent", async () => {
  const ui = await windowFor([ade]);
  const agent = ui.agents[0];
  for (const patch of [{ created_ms: agent.created_ms + 1 }, { program: { shell: true } }, { status: "blocked" }]) {
    ui.agents[0] = { ...agent, ...patch };
    ui.key("t");
    await ui.flush();
    ui.key("escape");
  }
  assert.ok(!ui.calls.some(c => c[0] === "hc"));
  assert.equal(ui.runs.length, 0);
  ui.agents[0] = agent;
  ui.fail("offline");
  ui.key("t");
  await ui.flush();
  assert.ok(ui.inbox.view.error);
  assert.equal(ui.runs.length, 0);
});

test("a question picker never confirms the pending answer, even on Enter", async () => {
  const ui = await windowFor([ade]);
  const [agent] = ui.agents;
  ui.agents[0] = { ...agent, address: "t42", machine: "remote", status: "working" };
  ui.key("1");
  ui.click(`full-${ade.key}-explain`);
  ui.key("enter");
  await ui.flush();
  assert.equal(ui.outputs.length, 0);
  assert.ok(!ui.nodes.get(`full-${ade.key}-choose`)?.click);
  ui.key("escape");
  assert.equal(ui.inbox.view.notice, null);
  assert.equal(ui.inbox.view.draft.choice, "0");
  ui.click(`full-${ade.key}-explain`);
  ui.click(`full-${ade.key}-remote/t42`);
  await ui.flush();
  const sent = ui.calls.filter(c => c[0] === "hc");
  assert.equal(sent.length, 1);
  assert.deepEqual(sent[0].slice(-4, -1), ["working", "--", "remote/t42"]);
  assert.ok(sent[0].at(-1).includes(ade.options[0].cost));
  assert.deepEqual(ui.runs, [["terminal.peek", { terminal: "remote/t42" }]]);
  assert.equal(ui.inbox.view.draft.choice, "0");
  assert.equal(ui.outputs.length, 0);
});

test("discussion checks terminal birth and card revision again before sending", async () => {
  for (const change of ["agent", "card"]) {
    const ui = await windowFor([ade]);
    ui.key("t");
    if (change === "agent") ui.agents.length = 0;
    else ui.inbox.view.current = { ...ui.inbox.view.snapshot, cards: [{ ...ade, rev: "later" }] };
    await ui.flush();
    assert.equal(ui.runs.length, 0);
    assert.ok(ui.inbox.view.error);
    assert.ok(!ui.calls.some(c => c[0] === "hc"));
  }
});

test("form deep link, source terminal, processed tab and explicit dismissal", async () => {
  const ui = await windowFor();
  ui.click(`item-${form.key}`);
  ui.key("o");
  assert.equal(ui.store.get("hj-artifacts.open").block, form.report.block);
  assert.deepEqual(ui.runs.at(-1), ["mod.open", { name: "hj-artifacts" }]);
  ui.key("t");
  await ui.flush();
  assert.deepEqual(ui.runs.at(-1), ["pane.focus", { terminal: form.recipient.address }]);
  assert.ok(ui.calls.find(c => c[0] === "hc").at(-1).includes(form.key));
  ui.key("x");
  assert.equal(ui.inbox.view.draft, null);
  ui.click("outbox");
  assert.equal(ui.inbox.cursor, answered.key);
  ui.key("1");
  ui.key("enter");
  await ui.flush();
  assert.ok(ui.calls.some(argv => argv.includes("--replace") && argv.includes(answered.answer.delivery_id)));
  ui.click("open");
  ui.click(`item-${action.key}`);
  ui.key("x");
  assert.equal(ui.calls.some(argv => argv.includes("--dismiss")), false);
  ui.key("enter");
  await ui.flush();
  assert.ok(ui.calls.some(argv => argv.includes("--dismiss")));
});

test("A previews only a valid recommendation; Enter previews a bare action and opens forms", async () => {
  const ui = await windowFor([ade, action, form]);
  const before = ui.calls.length;
  ui.key("a");
  assert.equal(ui.inbox.view.draft?.choice, ade.recommend.id);
  assert.equal(ui.calls.length, before);
  ui.key("enter");
  await ui.flush();
  assert.ok(ui.calls.some(argv => argv.includes("--choice") && argv.at(-1) === ade.recommend.id));
  ui.click(`item-${form.key}`);
  ui.key("enter");
  assert.equal(ui.store.get("hj-artifacts.open").block, form.report.block);
  ui.click(`item-${action.key}`);
  ui.key("a");
  assert.equal(ui.inbox.view.draft, null);
  ui.key("enter");
  assert.equal(ui.inbox.view.draft?.type, "action");
  assert.equal(ui.calls.some(argv => argv.includes("resolve")), false);
  ui.key("enter");
  await ui.flush();
  assert.equal(ui.calls.filter(argv => argv.includes("resolve")).length, 1);
});

const received = { ...answered, key: "hc:08c7b6:H3", answer: { ...answered.answer,
  delivery_id: "08c7b6.H3-1", delivery: { ...answered.answer.delivery, state: "delivered" } } };
const done = { ...answered, state: "done", answer: { ...answered.answer, delivery: received.answer.delivery } };

test("outbox isolates pending deliveries from receipts and submitted forms, and history edits keep the cursor", async () => {
  const submitted = { ...form, state: "answered", answer: { delivery_id: null, delivery: null } };
  const ui = await windowFor([answered, received, submitted]);
  ui.click("outbox");
  assert.ok(ui.nodes.has(`item-${answered.key}`));
  assert.ok(!ui.nodes.has(`item-${received.key}`));
  assert.ok(!ui.nodes.has(`item-${form.key}`));
  ui.inbox.view.client.deliveryItem = card => card.key === answered.key ? { state: "delivered" } : null;
  ui.render();
  assert.ok(!ui.nodes.has(`item-${answered.key}`), "a new journal receipt beats the previous list");
  ui.inbox.view.client.deliveryItem = () => null;
  ui.click("answered");
  await ui.flush();
  assert.ok(ui.nodes.has(`item-${received.key}`));
  assert.ok(ui.nodes.has(`item-${form.key}`));
  assert.ok(!ui.nodes.has(`item-${answered.key}`));
  ui.click(`item-${received.key}`);
  ui.inbox.view.client.answer = async () => ({ already: false });
  ui.key("1");
  ui.key("enter");
  await ui.flush();
  assert.equal(ui.inbox.cursor, received.key);
});

test("replacing a delivered answer follows that card into the outbox instead of selecting an unrelated one", async () => {
  const ui = await windowFor([done, received]);
  assert.ok(ui.calls.filter(args => args.includes("list")).every(args => args.includes("active")));
  ui.click("answered");
  await ui.flush();
  assert.ok(ui.calls.at(-1).includes("all"));
  ui.click(`item-${done.key}`);
  ui.inbox.view.client.answer = async () => {
    await ui.refresh([answered, received]);
    return { already: false, delivery_id: answered.answer.delivery_id };
  };
  ui.key("1");
  ui.key("enter");
  await ui.flush();
  assert.equal(ui.inbox.cursor, answered.key);
  assert.equal(ui.inbox.tab, "outbox");
  assert.ok(ui.calls.at(-1).includes("active"));
});

test("settings refresh keeps the history view on the full projection", async () => {
  const ui = await windowFor([done]);
  ui.click("answered");
  await ui.flush();
  ui.store.set(SETTINGS_REV, 1);
  ui.render();
  await ui.flush();
  assert.equal(ui.inbox.cursor, done.key);
  assert.ok(ui.calls.at(-1).includes("all"));
});

test("answered to done with identical delivery ID preserves the current edit", async () => {
  const ui = await windowFor([received]);
  ui.click("answered");
  await ui.flush();
  ui.key("r");
  const input = ui.inbox.view.draft.input;
  await ui.refresh([{ ...received, state: "done" }]);
  assert.equal(ui.inbox.view.draft?.input, input);
});

test("a triage change during the switch to history cannot discard an edit based on the active projection", async () => {
  const ui = await windowFor([answered]);
  ui.click("outbox");
  ui.key("r");
  const input = ui.inbox.view.draft.input;
  input.text = "수정 중";
  await ui.refresh([done, ade]);
  assert.equal(ui.inbox.tab, "answered");
  ui.inbox.view.client.markSeen(ade, ui.cx);
  assert.equal(ui.inbox.view.draft?.input, input);
  await ui.flush();
  assert.equal(ui.inbox.view.draft?.input, input);
  await ui.refresh([]);
  assert.ok(input.released, "a complete history projection can retire a removed answer");
});

test("a receipt for the same answer keeps the draft visible; a replacement invalidates it", async () => {
  const ui = await windowFor([answered]);
  ui.click("outbox");
  ui.key("r");
  const input = ui.inbox.view.draft.input;
  input.text = "수정 중";
  await ui.refresh([done]);
  await ui.flush();
  assert.equal(ui.inbox.view.draft?.input, input);
  assert.equal(ui.inbox.cursor, done.key);
  assert.ok(ui.nodes.has(`full-${done.key}-submit`));
  await ui.refresh([{ ...done, answer: { ...done.answer, delivery_id: "08c7b6.H1-2" } }]);
  assert.ok(input.released);
});

test("scope filters match exact project roots and linked run IDs, with a reset to all", async () => {
  const other = { ...action, source: { ...action.source, project_root: "/else/shop" } };
  const ui = await windowFor([ade, proceed, form, other]);
  ui.click("filter-project");
  ui.click("project-/repo/shop");
  assert.ok(!ui.nodes.has(`item-${other.key}`));
  assert.ok(ui.nodes.has(`item-${form.key}`));
  ui.click("filter-run");
  ui.click("run-08c7b6");
  assert.ok(ui.nodes.has(`item-${ade.key}`));
  assert.ok(ui.nodes.has(`item-${proceed.key}`));
  assert.ok(!ui.nodes.has(`item-${form.key}`));
  ui.click("filter-reset");
  assert.ok(ui.nodes.has(`item-${other.key}`));
});

test("URL and file actions never dispatch untrusted schemes, executables or unverified paths", async () => {
  const ui = await windowFor([action]);
  const click = async (url, artifact) => {
    await ui.refresh([{ ...action, url, artifact }]);
    ui.click(`full-${action.key}-${url ? "url" : "file"}`);
    await ui.flush();
  };
  for (const url of ["file:///a.md", "ssh://foo", "javascript:bad()", "/tmp/a.command", "https://x\ny"]) {
    await click(url);
    assert.ok(ui.inbox.view.error, url);
  }
  for (const file of ["x.sh", "a.command", "b.app", "file:///repo/admin/evil.md", "../a.md", "/tmp/x.txt",
    "escape.md", "executable.md", "broken.md", "folder.md", "a.desktop"]) {
    await click(null, file);
    assert.ok(ui.inbox.view.error, file);
  }
  const opened = () => ui.calls.filter(([bin]) => ["open", "xdg-open", "/usr/bin/open"].includes(bin));
  assert.deepEqual(opened(), []);
  assert.deepEqual(ui.urls, []);
  await click(action.url);
  assert.deepEqual(ui.urls, [action.url]);
  await click(null, "docs/report.md");
  assert.deepEqual(opened(), [["/usr/bin/open", "--", "/repo/admin/docs/report.md"]]);
});

test("recipient picker excludes disconnected machines, disables blocked agents and rechecks changed terminals", async () => {
  const pending = { ...answered, answer: { ...answered.answer, delivery: {
    ...answered.answer.delivery, state: "unclaimed", recipient: null, route: null, token: null, claimed_ms: null, age_ms: null } } };
  const ui = await windowFor([pending]);
  ui.agents.push({ ...ui.agents[0], address: "off/t1", machine: "off" },
    { ...ui.agents[0], address: "t2", status: { state: "blocked" } });
  ui.click("outbox");
  const prefix = `full-${pending.key}`;
  ui.click(`${prefix}-retry`);
  assert.ok(!ui.nodes.has(`${prefix}-off/t1`));
  assert.ok(ui.nodes.has(`${prefix}-t2`));
  assert.ok(!ui.nodes.get(`${prefix}-t2`).click);
  const live = ui.nodes.get(`${prefix}-${ade.recipient.address}`);
  assert.match(live.tooltip, /대기 중/);
  ui.agents[0] = { ...ui.agents[0], created_ms: 1 };
  live.click(null, ui.cx);
  await ui.flush();
  assert.ok(ui.inbox.view.error);
  assert.equal(ui.outputs.length, 0);
  ui.inbox.view.client.retry = async () => { throw new Error("claim refused"); };
  ui.click(`${prefix}-${ade.recipient.address}`);
  await ui.flush();
  assert.equal(ui.inbox.view.error, "claim refused");
  assert.equal(ui.inbox.view.draft.type, "retry");
});

test("extra actions open at the pointer in a floating layer and leave the action row in place", async () => {
  const ui = await windowFor([ade]);
  const prefix = `full-${ade.key}`;
  const buttons = () => [...ui.nodes.keys()].filter(k => k.startsWith(prefix + "-") &&
    /-(choose|reply|snooze|dismiss|explain|terminal|report|jump)$/.test(k));
  const original = buttons();
  ui.agents.length = 0;
  const open = id => {
    ui.nodes.get(id).press({ local_position: { x: 23, y: 9 } }, ui.cx);
    ui.click(id);
    const popup = ui.nodes.get(id + "-popup");
    assert.ok(popup?.content, id);
    assert.deepEqual([popup.left, popup.top], [23, 9]);
  };
  ui.key("1");
  assert.deepEqual(buttons(), original);
  for (const name of ["dismiss", "snooze", "reply"]) {
    open(prefix + "-" + name);
    assert.deepEqual(buttons(), original);
    ui.nodes.get(prefix + "-menu").outside({ button: "left" }, ui.cx);
    ui.render();
    assert.equal(ui.inbox.view.draft, null);
  }
  open(prefix + "-reply");
  ui.inbox.view.draft.input.text = "임시 답변";
  ui.nodes.get(prefix + "-menu").outside({ button: "left" }, ui.cx);
  ui.render();
  open(prefix + "-reply");
  assert.equal(ui.inbox.view.draft.input.value(), "임시 답변");
  ui.key("escape");
  open("filter-project");
  ui.nodes.get("scope-options").outside({ button: "left" }, ui.cx);
  ui.render();
  assert.equal(ui.inbox.filter, null);
  ui.key("x");
  assert.ok(ui.nodes.get(prefix + "-dismiss-popup").content);
  assert.equal(ui.nodes.get(prefix + "-dismiss-popup").left, undefined, "keyboard uses the button");
  assert.equal(ui.outputs.length, 0);
  assert.equal(ui.calls.filter(c => c.includes("--dismiss")).length, 0);
});

test("panel mouse back and ⌘[ unwind the picker or editor, then restore the same list without submitting", async () => {
  const tree = { id: "panel-body", active: "inbox", children: [{ id: "inbox", content: { mod: "hj-inbox" } }] };
  const ui = await windowFor([ade, proceed], { role: "panel" }, tree);
  const back = () => {
    let stopped = false;
    ui.nodes.get("inbox").back({}, { ...ui.cx, stop_propagation() { stopped = true; } });
    assert.equal(stopped, true);
    ui.render();
  };
  const scroll = ui.inbox.scroll;
  ui.inbox.project = ade.source.project_root;
  ui.click(`item-${ade.key}`);
  ui.agents.length = 0;
  ui.key("r");
  back();
  assert.equal(ui.inbox.view.draft, null);
  assert.ok(ui.nodes.has("inbox-back"));
  ui.key("1");
  ui.agents.length = 0;
  ui.key("t");
  assert.ok(ui.inbox.view.contactPicker);
  await ui.command("leave");
  assert.ok(!ui.inbox.view.contactPicker);
  assert.ok(ui.nodes.has("inbox-back"));
  back();
  assert.equal(ui.inbox.view.draft, null);
  assert.ok(ui.nodes.has("inbox-rows"));
  assert.equal(ui.inbox.scroll, scroll);
  assert.equal(ui.inbox.cursor, ade.key);
  assert.equal(ui.inbox.project, ade.source.project_root);
  ui.key("enter");
  await ui.command("leave");
  assert.ok(ui.nodes.has("inbox-rows"));
  assert.equal(ui.outputs.length, 0);
  assert.equal(ui.runs.length, 0);
  await ui.command("leave");
  assert.deepEqual(ui.runs, [["agent.prev", undefined]]);
  tree.active = "teams";
  ui.render();
  await ui.command("leave");
  assert.equal(ui.runs.length, 1);
});

test("the button toggles the inbox in the shared panel and palette requests always show it", async () => {
  const panel = { id: "panel", hidden: true, children: [{ id: "panel-body", type: "stack", active: "teams", children: [
    { id: "inbox", content: { mod: "hj-inbox", props: { role: "panel" } } },
  ] }] };
  const tree = { children: [panel] };
  const show = [["layout.select", { stack: "panel-body", child: "inbox" }], ["layout.show", { id: "panel" }]];
  const button = await windowFor(cards, { role: "button" }, tree);
  button.click("hj-inbox-open");
  assert.deepEqual(button.runs, show);
  const ui = await windowFor(cards, { role: "panel" }, tree);
  assert.equal(ui.focus(), 0);
  assert.deepEqual(ui.calls, []);
  panel.hidden = false;
  panel.children[0].active = "inbox";
  ui.render(); await ui.flush();
  assert.ok(ui.nodes.has("inbox-rows"));
  assert.ok(ui.nodes.has("inbox-panel-header"));
  assert.ok(ui.nodes.get("open").children.includes("답변 대기 3"));
  assert.equal(ui.inbox.view.snapshot.counts.open, 3);
  ui.key("enter");
  assert.ok(ui.nodes.has("inbox-back"));
  assert.ok(!ui.nodes.has("inbox-rows"));
  assert.equal(ui.outputs.length, 0);
  const selected = ui.inbox.cursor;
  ui.key("escape");
  assert.equal(ui.inbox.cursor, selected);
  assert.ok(ui.nodes.has("inbox-rows"));
  button.render(); button.click("hj-inbox-open");
  assert.deepEqual(button.runs.at(-1), ["layout.hide", { id: "panel" }]);
  const launcher = await windowFor([], { overlay: "popup" }, tree);
  assert.deepEqual(launcher.opened, []);
  assert.deepEqual(launcher.closed, ["popup"]);
  assert.deepEqual(launcher.runs, show);
  ui.key("escape");
  assert.deepEqual(ui.runs.at(-1), ["layout.hide", { id: "panel" }]);
});

test("optional button uses visible count and unread dot, not its own Dock badge", async () => {
  const ui = await windowFor(cards, { role: "button" });
  const button = ui.nodes.get("hj-inbox-open");
  assert.match(button.tooltip, /요청함 · 답변 대기 3건/);
  assert.equal(button.accessibility_label, "요청함");
  assert.ok(button.children.every(child => typeof child !== "string"));
  assert.equal(button.children.length, 2);
  ui.click("hj-inbox-open");
  assert.deepEqual(ui.runs.at(-1), ["mod.open", { name: "hj-inbox" }]);
  ui.inbox.close();
});

test("panel header expand icon opens the full popup window with current tab, filters and card", async () => {
  const panel = { id: "panel", hidden: false, children: [{ id: "panel-body", type: "stack", active: "inbox", children: [
    { id: "inbox", content: { mod: "hj-inbox", props: { role: "panel" } } },
  ] }] };
  const tree = { children: [panel] };
  const ui = await windowFor([ade, proceed, done, received], { role: "panel" }, tree);
  const btn = ui.nodes.get("inbox-popup");
  assert.equal(btn.size, 22);
  assert.equal(btn.tooltip, "팝업으로 크게 보기");
  assert.equal(btn.accessibility_label, "팝업으로 크게 보기");
  assert.equal(ui.nodes.get("mods/hj-inbox/expand.svg")?.size, 12);
  ui.click("answered");
  await ui.flush();
  ui.click("filter-project");
  ui.click(`project-${received.source.project_root}`);
  ui.click(`item-${received.key}`);
  assert.ok(ui.nodes.has("inbox-back"));
  assert.ok(ui.nodes.has("inbox-popup"));
  ui.inbox.view.busy = received.key;
  ui.click("inbox-popup");
  assert.deepEqual(ui.opened, [], "busy state blocks opening a duplicate popup");
  ui.inbox.view.busy = null;
  ui.click("inbox-popup");
  assert.equal(ui.opened.length, 1);
  assert.deepEqual(ui.opened[0], {
    mod: "hj-inbox", kind: "window", key: "hj-inbox", width: 0.74, height: 0.72,
    props: {
      role: "inbox", popup: true, tab: "answered", cursor: received.key,
      project: received.source.project_root, run: null, expanded: false,
    },
  });
  assert.deepEqual(ui.runs, [], "opening the popup keeps the side panel untouched");
  assert.ok(!ui.nodes.has(`full-${received.key}-choices`), "narrow panel keeps single-column detail layout");

  const popup = await windowFor([ade, proceed, done, received], { ...ui.opened[0].props, overlay: "win" }, tree);
  assert.deepEqual(popup.closed, [], "popup: true stays open even when the side panel exists");
  assert.equal(popup.inbox.tab, "answered");
  assert.equal(popup.inbox.project, received.source.project_root);
  assert.equal(popup.inbox.cursor, received.key);
  assert.ok(popup.nodes.has("inbox-rows"));
  assert.ok(popup.nodes.has(`detail-${received.key}`));
  assert.ok(!popup.nodes.get(`detail-${received.key}`).scrollY, "popup detail delegates scrolling to each split pane");
  assert.ok(popup.nodes.get(`full-${received.key}-body`)?.scrollY, "body pane scrolls independently");
  assert.equal(popup.nodes.get(`full-${received.key}-choices`)?.width, 380, "choices sit in a fixed right column");
  assert.ok(popup.nodes.get(`full-${received.key}-options`)?.scrollY, "options list scrolls independently inside the right pane");
  assert.ok(popup.nodes.has(`full-${received.key}-actions`), "actions stay pinned at the bottom of the right pane");
  assert.ok(!popup.nodes.has("inbox-popup"), "the full window does not render the panel popout icon");
  assert.ok(popup.calls.some(args => args.includes("list") && args.includes("all")));
  popup.key("escape");
  assert.deepEqual(popup.closed, ["win"]);
});

test("processed items show the chosen option and note in both list rows and the detail card", async () => {
  const dupText = {
    ...done,
    key: "hc:08c7b6:H9",
    answer: { ...done.answer, choice: "B", text: "B: 합니다체" },
  };
  const chatDismissed = {
    ...done,
    key: "hc:08c7b6:H10",
    state: "dismissed",
    answer: { ...done.answer, choice: null, text: "채팅에서 PR 생성까지만 진행하기로 결정" },
  };
  const plainDismissed = {
    ...done,
    key: "hc:08c7b6:H11",
    state: "dismissed",
    answer: { ...done.answer, choice: null, text: "dismissed" },
  };
  assert.deepEqual(decisions.answerSummary(dupText), {
    choiceId: "B", choiceNumber: 2, choiceLabel: "합니다체", note: null, dismissed: false, text: "합니다체",
  });
  assert.deepEqual(decisions.answerSummary(chatDismissed), {
    choiceId: null, choiceNumber: null, choiceLabel: null,
    note: "채팅에서 PR 생성까지만 진행하기로 결정", dismissed: true,
    text: "채팅에서 PR 생성까지만 진행하기로 결정",
  });
  assert.equal(decisions.answerSummary(plainDismissed).text, null);

  const ui = await windowFor([done, dupText, chatDismissed, plainDismissed]);
  ui.click("answered");
  await ui.flush();
  assert.ok(ui.nodes.get(`item-answer-${done.key}`)?.children.includes("✓ 합니다체 · 공지와 맞춰 주세요"));
  assert.ok(ui.nodes.get(`item-answer-${dupText.key}`)?.children.includes("✓ 합니다체"));
  assert.ok(ui.nodes.get(`item-answer-${chatDismissed.key}`)?.children.includes("채팅에서 PR 생성까지만 진행하기로 결정"));
  assert.ok(!ui.nodes.has(`item-answer-${plainDismissed.key}`));

  ui.click(`item-${done.key}`);
  assert.ok(ui.nodes.has(`full-${done.key}-answer`));
  assert.ok(ui.nodes.has("text:내 선택"));
  assert.ok(ui.nodes.has("text:2. 합니다체"));
  assert.ok(ui.nodes.has("text:공지와 맞춰 주세요"));
  assert.ok(ui.nodes.has(`full-${done.key}-chosen-B`), "chosen option gets a visible 선택함 badge");
  assert.ok(!ui.nodes.has(`full-${done.key}-chosen-A`));

  ui.click(`item-${chatDismissed.key}`);
  assert.ok(ui.nodes.has(`full-${chatDismissed.key}-answer`));
  assert.ok(ui.nodes.has("text:채팅에서 PR 생성까지만 진행하기로 결정"));
});
