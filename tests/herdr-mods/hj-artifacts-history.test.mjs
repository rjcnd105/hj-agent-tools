import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { pinModel, commentArgs, draftId, entryTarget } from "../../herdr/hj-artifacts/comments-model.js";
import { historyModel, historyRows } from "../../herdr/hj-artifacts/history-model.js";
import { validReport } from "../../herdr/hj-artifacts/report-schema.js";

const goldenDir = new URL("../../crates/ade/tests/golden/", import.meta.url);
const golden = (name) => JSON.parse(readFileSync(new URL(`${name}.view.json`, goldenDir), "utf8"));
const data = (src) => `data:text/javascript;base64,${Buffer.from(src).toString("base64")}`;
const path = new URL("../../herdr/hj-artifacts/", import.meta.url);
const host = data(`
export const state = { calls: [], values: new Map(), views: [] };
export const storage = {
  getItem: (key) => state.values.get(key) ?? null, setItem: (key, value) => state.values.set(key, value),
  removeItem: (key) => state.values.delete(key),
};
export async function exec(bin, argv) {
  state.calls.push({ bin, argv });
  if (argv[2] === 'view') return state.views.shift();
  return { code: 0, stdout: 'sample.new-comment' };
}
export const readTextFile = null;
export class View {}
export function element(type = 'div', source) {
  const spec = { type, source, id: null, children: [], styles: new Map(), events: new Map(), attached: false };
  const append = (child) => {
    if (child?.spec) { if (child.spec.attached) throw Error('element already attached: ' + child.spec.id); child.spec.attached = true; }
    spec.children.push(child);
  };
  const node = new Proxy({}, { get(_target, method) {
    if (method === 'spec') return spec;
    if (method === 'then') return undefined;
    return (...args) => {
      if (spec.attached) throw Error('cannot change attached element: ' + spec.id);
      if (method === 'id') spec.id = args[0];
      else if (method === 'child') append(args[0]);
      else if (method === 'children') args[0].forEach(append);
      else if (method === 'when' && args[0]) return args[1](node);
      else if (method.startsWith('on_')) spec.events.set(method, args.at(-1));
      else spec.styles.set(method, args);
      return node;
    };
  }});
  return node;
}
export const div = () => element(), h_flex = div, v_flex = div, image = div, Button = {}, PathBuilder = {};
export const TextView = { markdown: (id, text) => element('markdown', text).id(id) };
export const Textarea = { new: () => element('textarea') };
export const TextareaState = { new: ({ value }) => {
  const box = { handlers: {}, value: () => value, set_value: (s) => { value = s; },
    on: (event, handler) => { box.handlers[event] = handler; }, set_auto_grow() {}, release() {},
    focus: () => box.handlers.focus?.(), blur: () => box.handlers.blur?.() };
  return box;
}};
`);
const mocks = { "gpui-kit": host, "gpui-base": host, herdr: host,
  "./comment-delivery.js": data(`export const canRetryDelivery = () => false, deliveryRecoveryAt = () => null, needsDeliveryStatus = () => false;`),
  "./scroller.js": data(`export class Scroller { setTop(top) { this.top = top; } } export const unzoom = (n) => n;`) };
const moduleURL = (name, transform = (s) => s) => data(transform(readFileSync(new URL(name, path), "utf8"))
  .replace(/from "([^"]+)"/g, (_m, spec) => `from "${mocks[spec] ?? new URL(spec, path).href}"`));
mocks["./blocks.js"] = moduleURL("blocks.js");
mocks["./comments.js"] = moduleURL("comments.js", (source) =>
  `import { storage as localStorage } from "herdr";\n${source}`);
const { Comments } = await import(mocks["./comments.js"]);
const { Viewer } = await import(moduleURL("viewer.js"));
const { state, div } = await import(host);
const t = new Proxy({}, { get: (_, token) => String(token) });
const id = (key) => `sample.${key.toString(16).padStart(32, "0")}`;
const [first, other, question, issued, revision, ask, qaAsk, oldPin, loose, anchored, orphan] =
  Array.from({ length: 11 }, (_, i) => id(i + 1));

function fixture() {
  const model = golden("history");
  const [a, b, c] = model.sections.flatMap((section) => section.blocks).map(({ id }) => id);
  const makeThread = (id, created_ms, fields) => ({ id, created_ms, body: "thread", version: 1, resolved: false, replies: [], ...fields });
  return Object.assign(model, {
    id: "sample", version: 2, testBlocks: [a, b, c],
    history: [
      { id: issued, kind: "version", created_ms: 1, version: 1, via: "publish", changed: [], changed_n: 0 },
      { id: first, kind: "choice", created_ms: 2, version: 1, by: null, block: a,
        what: "재시도 횟수", pick: "한 번만", why: "두 번째부터는 같은 장애에 또 걸린다", over: [{ name: "세 번", why_not: "장애 중 부하가 세 배" }] },
      { id: other, kind: "choice", created_ms: 4, version: 1, by: "작성자 A", block: a,
        what: "작업 순서", pick: "먼저 기록", why: "복구 시점이 명확해진다", over: [{ name: "먼저 전송", why_not: "기록을 잃는다" }] },
      { id: question, kind: "qa", created_ms: 6, version: 2, by: "작성자 B", block: null,
        q: "왜 헤더로 보냈어?", a: "첫 줄 요약\n\n- 두 번째 줄 **근거**\n- 마지막 줄까지 보존" },
      { id: revision, kind: "version", created_ms: 8, version: 2, via: "patch", changed: [a, b], changed_n: 3 },
    ],
    pins: [makeThread(oldPin, 3, { outdated: true, location: null }), makeThread(anchored, 5, { outdated: false, location: { block: a, row: 0 } })],
    feedback: [makeThread(loose, 2, { resolved: true }), makeThread(ask, 7, { entry: other, intent: "ask" }),
      makeThread(orphan, 5, { entry: id(99), intent: "ask" }),
      makeThread(qaAsk, 7, { entry: question, intent: "ask", resolved: true,
        replies: [{ id: id(100), body: "설명했습니다", created_ms: 8 }] })],
  });
}

function harness(model = fixture()) {
  state.calls.length = 0;
  state.views.length = 0;
  state.values.clear();
  const timers = [], tasks = [], jumps = [], sends = [], reveal = [];
  let reloads = 0;
  const cx = { notify() {}, stop_propagation() {}, timer: { after(ms, fn) { timers.push([ms, fn]); } }, spawn(fn) { tasks.push(fn(cx)); } };
  const location = { cli: "ade", store: "/fixture" };
  const opts = { id: model.id, location, qa: true, focus() {}, go() {}, reload() { reloads++; },
    jump(block) { jumps.push([block, c.open]); }, timelineScroll: { scroll_to_item(index) { reveal.push(index); } },
    delivery: { read: () => ({}), send: (_location, id) => sends.push(id) } };
  const c = new Comments(opts);
  c.choice = { recipient: { address: "agent" }, isAuthor: true };
  c.update(model, false);
  const draw = () => c.sidebar(t, c.narrow ? 320 : 340, c.narrow);
  return { c, cx, model, opts, jump: jumps, sends, reveal, draw, calls: state.calls, reloads: () => reloads,
    settle: () => Promise.all(tasks.splice(0)), flushFocus() { for (const [, fn] of timers.splice(0)) fn(cx); } };
}
const nodes = (root) => root?.spec ? [root.spec, ...root.spec.children.flatMap(nodes)] : [];
const texts = (root) => nodes(root).flatMap(({ children }) => children.filter((child) => typeof child === "string"));
const find = (root, id) => nodes(root).find((node) => node.id === id);
const hit = (root, id, cx, event = "on_click") => {
  const handler = find(root, id)?.events.get(event);
  assert.equal(typeof handler, "function", `${event} on ${id}`);
  handler({}, cx);
};
const timeline = (h) => h.c.visibleHistory().map(({ id }) => id);

// 1: one stable timeline. A folded parent is still present, so its thread is not shown twice.
test("H2.1: merges by time and id; nests live targets and keeps orphan feedback at top level", () => {
  const h = harness();
  assert.deepEqual(timeline(h), [issued, first, oldPin, other, anchored, orphan, question, revision]);
  assert.equal(find(h.draw(), `history-row-${ask}`), undefined);
  hit(h.draw(), `history-toggle-${other}`, h.cx);
  const tree = h.draw(), parent = find(tree, `history-row-${other}`);
  assert.equal(find({ spec: parent }, `comment-side-${ask}`)?.id, `comment-side-${ask}`);
  assert.equal(nodes(tree).filter(({ id }) => id === `comment-side-${ask}`).length, 1);
  assert.ok(find(tree, `history-row-${orphan}`));
  assert.ok(historyRows(h.c.history, "All", false).indexOf(h.c.history.stream.find(({ id }) => id === loose)) > 0,
    "a tied comment sorts after the choice by ID");
});

// 2: 미해결 is for top-level threads only, not answers on an open history card.
test("H2.2: filters the stream and preserves resolved nested answers under qa", () => {
  const h = harness();
  for (const [filter, list] of [["Choices", [first, other]], ["Questions", [orphan, question, ask]],
    ["Feedback", [orphan, ask]], ["Pins", [oldPin, anchored]]]) {
    hit(h.draw(), `comments-filter-${filter}`, h.cx);
    assert.deepEqual(timeline(h), list);
  }
  hit(h.draw(), "comments-filter-Questions", h.cx);
  hit(h.draw(), `history-toggle-${question}`, h.cx);
  assert.ok(find(h.draw(), `comment-side-${qaAsk}`));
  hit(h.draw(), "comments-filter-Feedback", h.cx);
  assert.deepEqual(timeline(h), [orphan, ask]);
  hit(h.draw(), "comments-filter-open", h.cx);
  assert.deepEqual(timeline(h), [loose, orphan, ask, qaAsk]);
  hit(h.draw(), "comments-filter-All", h.cx);
  assert.ok(!timeline(h).includes(qaAsk));
});

test("H2.3: schema 1 accepts omitted history and skips future kinds without accepting a non-array", () => {
  const m = fixture();
  assert.ok(validReport(m, m.id));
  for (const history of [undefined, []]) assert.ok(validReport({ ...m, history }, m.id));
  for (const history of [null, {}, "", 3]) assert.equal(validReport({ ...m, history }, m.id), false);
  const future = { ...m, history: [...m.history, { kind: "future", a: 3 }] };
  assert.ok(validReport(future, m.id));
  assert.deepEqual(historyModel(future, pinModel(future)).entries, m.history);
  assert.equal(validReport({ ...m, history: [{ ...m.history[1], over: 9 }] }, m.id), false);
});

test("H2.4: CLI argv uses entry, then exactly one of prompt, switch, or body; drafts use entry id", () => {
  for (const [target, body, prompt, flag] of [[entryTarget(first), "", "왜", "--prompt=왜"],
    [entryTarget(question), "", "더 쉽게", "--prompt=더 쉽게"], [entryTarget(first, 0), "", null, "--switch=0"],
    [entryTarget(first), "-- 내 질문\n두 번째 줄", null, "--body=-- 내 질문\n두 번째 줄"]]) {
    assert.deepEqual(commentArgs("sample", target, body, prompt), ["comment", "add", `--entry=${target.id}`, flag, "--", "sample"]);
    assert.equal(draftId(target), `entry:${target.id}`);
  }
});

test("H2.5: switch arms, cancels with Escape or an outside press, and sends only on the second click; hide uses CLI", async () => {
  const h = harness();
  const change = `history-confirm-${first}:0`, hide = `history-confirm-${first}:hide`;
  hit(h.draw(), `history-toggle-${first}`, h.cx);
  hit(h.draw(), change, h.cx);
  assert.deepEqual(find(h.draw(), change).children, ["바꾸기 확인"]);
  assert.equal(h.calls.length, 0);
  assert.equal(h.c.escape(h.cx), true);
  hit(h.draw(), change, h.cx);
  hit(h.draw(), change, h.cx, "on_mouse_down_out");
  hit(h.draw(), `history-toggle-${question}`, h.cx);
  assert.deepEqual(find(h.draw(), change).children, ["이걸로"]);
  hit(h.draw(), change, h.cx);
  assert.equal(h.calls.length, 0);
  hit(h.draw(), change, h.cx);
  await h.settle();
  assert.deepEqual(h.calls[0].argv, ["--store", "/fixture", "comment", "add", `--entry=${first}`, "--switch=0", "--", "sample"]);
  assert.deepEqual(h.sends, ["sample.new-comment"]);
  hit(h.draw(), hide, h.cx);
  assert.equal(h.calls.length, 1);
  hit(h.draw(), hide, h.cx);
  await h.settle();
  assert.deepEqual(h.calls[1].argv, ["--store", "/fixture", "log", "hide", "--", first]);
  assert.equal(h.reloads(), 2);
  assert.equal(h.sends.length, 1);
});

test("H2.6: a pending ask disables the action; a resolved one allows another; D31 renders the whole Markdown only when opened", async () => {
  const h = harness();
  hit(h.draw(), `history-toggle-${other}`, h.cx);
  assert.equal(find(h.draw(), `history-ask-${other}`).events.has("on_click"), false);
  assert.ok(texts(h.draw()).includes("답 기다리는 중"));
  assert.ok(texts(h.draw()).includes("A 첫 줄 요약"));
  assert.ok(!nodes(h.draw()).some(({ type }) => type === "markdown"));
  hit(h.draw(), `history-toggle-${question}`, h.cx);
  const answer = find(h.draw(), `history-answer-${question}`);
  assert.equal(answer.source, h.model.history.find(({ id }) => id === question).a);
  assert.deepEqual(answer.styles.get("selectable"), [false]);
  hit(h.draw(), `history-ask-${question}`, h.cx);
  await h.settle();
  assert.ok(h.calls[0].argv.includes("--prompt=더 쉽게"));
  assert.equal(find(h.draw(), `history-ask-${question}`).events.has("on_click"), false, "waits while the CLI reread is in flight");
  hit(h.draw(), `history-question-${question}`, h.cx);
  assert.equal(draftId(h.c.editor.target), `entry:${question}`);
  assert.equal(nodes(h.draw()).filter(({ id }) => id === `comments-compose-entry-${question}`).length, 1);
  h.c.editor.input.set_value("내 질문을 끝까지 보냅니다.");
  h.c.change(h.c.editor, h.cx);
  h.c.submit(h.c.editor, h.cx);
  await h.settle();
  assert.ok(h.calls[1].argv.includes("--body=내 질문을 끝까지 보냅니다."));
});

test("H2.7: block jumps use current IDs, close a sheet first, and rotate through surviving version blocks", () => {
  const h = harness(), [a, b] = h.model.testBlocks;
  h.c.open = true; h.c.narrow = true;
  assert.equal(find(h.draw(), `history-jump-${question}`), undefined);
  assert.equal(find(h.draw(), `history-jump-${oldPin}`), undefined);
  hit(h.draw(), `history-jump-${first}`, h.cx);
  assert.deepEqual(h.jump, [[a, false]]);
  assert.equal(h.c.cursor, a);
  h.c.open = true; h.c.narrow = false;
  hit(h.draw(), `history-jump-${revision}`, h.cx);
  hit(h.draw(), `history-jump-${revision}`, h.cx);
  assert.deepEqual(h.jump.slice(1), [[a, true], [b, true]]);
  assert.ok(texts(h.draw()).some((s) => s.includes("블록 3개 바뀜")));
});

test("H2.8: only full block gutters carry ◆ and the chip isolates that block's entries and pins", () => {
  const h = harness(), [a, b] = h.model.testBlocks;
  const gutter = (block, row = null) => h.c.decorate(t, block, row, div());
  assert.equal(find(gutter(b), `history-block-${b}`), undefined);
  assert.equal(find(gutter(a, 0), `history-block-${a}`), undefined);
  assert.deepEqual(find(gutter(a), `history-block-${a}`).children, ["◆2"]);
  hit(gutter(a), `history-block-${a}`, h.cx);
  assert.equal(h.c.open, true);
  assert.deepEqual(timeline(h), [first, other, anchored]);
  assert.deepEqual(find(h.draw(), "history-clear-block").children, ["이 블록 ×"]);
  hit(h.draw(), "history-clear-block", h.cx);
  assert.equal(find(h.draw(), "history-clear-block"), undefined);
  assert.ok(timeline(h).includes(question));
});

test("H2.9: h opens history; arrows reveal rows; Enter expands; b jumps; editors keep those keys", () => {
  const h = harness(), [a] = h.model.testBlocks;
  h.c.open = false;
  assert.equal(h.c.key("h", h.cx), true);
  assert.equal(h.c.sideKeys, true);
  h.c.key("down", h.cx);
  h.c.key("down", h.cx);
  assert.equal(h.c.historyCursor, first);
  h.c.key("up", h.cx);
  assert.equal(h.c.historyCursor, issued);
  h.c.key("down", h.cx);
  assert.deepEqual(h.reveal, [0, 1, 0, 1]);
  h.c.key("enter", h.cx);
  assert.ok(h.c.expanded.has(first));
  h.c.key("b", h.cx);
  assert.deepEqual(h.jump, [[a, true]]);
  hit(h.draw(), `history-question-${first}`, h.cx);
  h.flushFocus();
  assert.ok(h.c.focused);
  for (const key of ["up", "down", "enter", "b", "h"]) assert.equal(h.c.key(key, h.cx), false);
});

test("H2.10: choice-only reports do not open the panel and count choices in the toolbar", () => {
  const model = fixture();
  model.history = model.history.filter(({ kind }) => kind === "choice");
  model.pins = []; model.feedback = [];
  const { c } = harness(model);
  assert.equal(c.open, false);
  assert.equal(c.historyTitle(model), "히스토리 · 선택 2");
  const legacy = { ...model }; delete legacy.history;
  c.update(legacy, false);
  assert.deepEqual(c.visibleHistory(), []);
  assert.equal(c.historyTitle(legacy), "히스토리");
});

test("H2.12: QA command route exercises the same actions and dump reports history state", async () => {
  const h = harness();
  const viewer = new Viewer({ id: h.model.id }, { width: 1200, height: 700 }, h.opts);
  viewer.data = { model: h.model };
  viewer.comments = h.c;
  const command = (name) => viewer.qaHistory(`qa-history-${name}`, h.cx);
  command("open"); command("expand");
  assert.equal(h.c.open, true);
  assert.equal(h.c.dump().history.find(({ id }) => id === first).expanded, true);
  command("why"); await h.settle();
  assert.ok(h.calls[0].argv.includes("--prompt=왜"));
  command("switch"); assert.equal(h.calls.length, 1);
  command("switch"); await h.settle();
  assert.ok(h.calls[1].argv.includes("--switch=0"));
  command("block");
  assert.deepEqual(h.c.dump().history_filter, { kind: "All", open_only: true, block: h.model.testBlocks[0] });
  const ui = h.draw();
  assert.equal(h.c.dump().history_frame.entries, 3);
  assert.ok(nodes(ui).every(({ styles }) => (styles.get("text_size")?.[0] ?? 11) >= 11));
  assert.ok(nodes(ui).every(({ events }) => ![...events.keys()].some((name) => /drag|selection|hover/.test(name))));
});

test("version rows expand their linked feedback exactly once, even when it is resolved", () => {
  const model = golden("history");
  const version = model.history.find(({ kind }) => kind === "version");
  const note = { ...model.feedback[0], entry: version.id, body: "이 버전의 변경에 대한 의견" };
  delete note.intent;
  model.feedback = [note];
  const h = harness(model);
  assert.ok(validReport(model, model.id));
  assert.equal(h.c.openOnly, true);
  assert.ok(!timeline(h).includes(note.id));
  assert.equal(find(h.draw(), `comment-side-${note.id}`), undefined);
  hit(h.draw(), `history-toggle-${version.id}`, h.cx);
  const tree = h.draw();
  assert.ok(find({ spec: find(tree, `history-row-${version.id}`) }, `comment-side-${note.id}`));
  assert.equal(texts(tree).filter((text) => text === note.body).length, 1);
  assert.equal(h.c.key("enter", h.cx), true);
  assert.equal(find(h.draw(), `comment-side-${note.id}`), undefined);
});

function waitingForRecipient(action) {
  const h = harness();
  h.c.choice = { recipient: null, isAuthor: false, options: [] };
  hit(h.draw(), `history-toggle-${first}`, h.cx);
  if (action === "switch") {
    for (let n = 0; n < 2; n++) hit(h.draw(), `history-confirm-${first}:0`, h.cx);
  } else hit(h.draw(), `history-ask-${first}`, h.cx);
  assert.equal(h.c.picker, true);
  assert.equal(h.calls.length, 0);
  return h;
}
const testRecipient = { key: "tester", agent: { address: "test" } };

test("closing the recipient picker cancels its confirmed change request across all dismissal paths", async (t) => {
  const dismissals = {
    toggle: (h) => hit(h.draw(), "recipient-picker", h.cx),
    escape: (h) => h.c.escape(h.cx),
    sidebar: (h) => hit(h.draw(), "artifact-feedback-close", h.cx),
    "author returned": (h) => {
      h.c.update({ ...h.model, author: { address: "t009", created_ms: 42 } }, false);
      h.c.syncRecipient(new Map([["t009@42", { address: "t009", created_ms: 42, status: "idle" }]]), null, h.cx);
      assert.equal(h.c.choice.isAuthor, true);
      h.c.syncRecipient(new Map(), null, h.cx);
    },
  };
  for (const [name, dismiss] of Object.entries(dismissals)) await t.test(name, async () => {
    const h = waitingForRecipient("switch");
    dismiss(h);
    assert.equal(h.c.picker, false);
    h.c.openPicker(h.cx);
    h.c.choose(testRecipient, h.cx);
    await h.settle();
    assert.equal(h.calls.length, 0);
  });
  await t.test("choosing directly still sends once", async () => {
    const h = waitingForRecipient("switch");
    h.c.choose(testRecipient, h.cx);
    await h.settle();
    assert.equal(h.calls.length, 1);
    assert.ok(h.calls[0].argv.includes("--switch=0"));
  });
});

test("deferred entry sends require the latest visible entry and no outstanding ask for a preset question", async (t) => {
  await t.test("an ask arrived while choosing a recipient", async () => {
    const h = waitingForRecipient("ask");
    h.c.update({ ...h.model, feedback: [...h.model.feedback, {
      id: id(129), entry: first, body: "why?", intent: "ask", resolved: false, created_ms: 20, version: 1, replies: [],
    }] }, false);
    assert.equal(find(h.draw(), `history-ask-${first}`).events.has("on_click"), false);
    h.c.choose(testRecipient, h.cx);
    await h.settle();
    assert.equal(h.calls.length, 0);
  });
  await t.test("an ask arrived after scheduling but before writing", async () => {
    const h = waitingForRecipient("ask");
    let run;
    h.cx.spawn = (fn) => { run = fn; };
    h.c.choose(testRecipient, h.cx);
    assert.equal(typeof run, "function");
    h.c.update({ ...h.model, feedback: [...h.model.feedback, {
      id: id(130), entry: first, body: "why?", intent: "ask", resolved: false, created_ms: 20, version: 1, replies: [],
    }] }, false);
    await run(h.cx);
    assert.equal(h.calls.length, 0);
    assert.equal(h.c.busy, null);
  });
  for (const action of ["ask", "switch"]) await t.test(`the entry was hidden before ${action}`, async () => {
    const h = waitingForRecipient(action);
    h.c.update({ ...h.model, history: h.model.history.filter(({ id }) => id !== first) }, false);
    h.c.choose(testRecipient, h.cx);
    await h.settle();
    assert.equal(h.calls.length, 0);
  });
});

test("a sent ask waits for a successful read started after the write, even if it was deleted before ever being seen", async () => {
  const h = harness();
  const viewer = new Viewer({ id: h.model.id }, { width: 1200, height: 700 }, h.opts);
  viewer.markSeen = () => {};
  viewer.comments = h.c;
  const button = () => find(h.draw(), `history-ask-${first}`).events.has("on_click");
  const snapshot = (model = h.model) => ({ code: 0, stdout: JSON.stringify(model) });
  const read = (response) => {
    state.views.push(response);
    viewer.load(h.opts.location, "/home", h.cx);
    return h.settle();
  };
  // This snapshot was read before the write but is applied after it.
  const stale = Promise.withResolvers();
  const loading = read(stale.promise);
  hit(h.draw(), `history-toggle-${first}`, h.cx);
  hit(h.draw(), `history-ask-${first}`, h.cx);
  await h.settle();
  assert.deepEqual(h.sends, ["sample.new-comment"]);
  stale.resolve(snapshot());
  await loading;
  h.c.update(viewer.model, false);
  assert.equal(button(), false, "an older read must not unguard the new ask");

  await read({ code: 1, stderr: "temporary failure" });
  assert.equal(button(), false, "a failed read establishes nothing");
  await read(snapshot()); // The new reader never observes the ID: another window deleted it.
  h.c.update(viewer.model, false);
  assert.equal(button(), true, "a successful later read is enough to clear waiting");

  hit(h.draw(), `history-ask-${first}`, h.cx);
  await h.settle();
  const pending = { id: h.sends[1], entry: first, body: "why?", intent: "ask", resolved: false,
    created_ms: 20, version: 1, replies: [] };
  await read(snapshot({ ...h.model, feedback: [...h.model.feedback, pending] }));
  h.c.update(viewer.model, false);
  assert.equal(button(), false, "the observed open thread still blocks another ask");
  await read(snapshot({ ...h.model, feedback: [...h.model.feedback, { ...pending, resolved: true }] }));
  h.c.update(viewer.model, false);
  assert.equal(button(), true, "the observed resolved thread allows another ask");
});

test("H2 wire fixture: schema 1 and the current CLI golden project through the same history path", () => {
  const model = golden("history");
  assert.ok(validReport(model, model.id));
  const h = harness(model);
  assert.ok(h.c.dump().history.some(({ kind }) => kind === "choice"));
  assert.ok(h.c.dump().history.some(({ kind }) => kind === "qa"));
  assert.ok(h.c.dump().history.some(({ kind }) => kind === "version"));
  assert.ok([...h.c.history.nested.values()].flat().some(({ thread }) => thread.intent === "ask" && thread.replies.length));
  const qa = model.history.find(({ kind }) => kind === "qa");
  assert.ok(texts(h.draw()).includes(`A ${qa.a.split(/\r?\n/, 1)[0]}`));
  hit(h.draw(), `history-toggle-${qa.id}`, h.cx);
  assert.equal(find(h.draw(), `history-answer-${qa.id}`).source, qa.a);
});
