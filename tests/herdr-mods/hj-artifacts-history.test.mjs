import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { pinModel, commentArgs, draftId, entryTarget } from "../../herdr/hj-artifacts/comments-model.js";
import { historyModel, historyRows } from "../../herdr/hj-artifacts/history-model.js";
import { extractSourceLinks, openLocalCommand, resolveLinkTarget, sectionRole } from "../../herdr/hj-artifacts/links.js";
import { fitOverview } from "../../herdr/hj-artifacts/view-model.js";
import { validReport } from "../../herdr/hj-artifacts/report-schema.js";
import { createDecisionInbox } from "../../herdr/lib/decision-inbox.js";

const specimen = JSON.parse(readFileSync(new URL("../fixtures/decision-cards.json", import.meta.url), "utf8")).cards[0];
function withDecision() {
  const model = golden("all-kinds-v2");
  const block = model.sections.flatMap((s) => s.blocks).find((b) => b.kind === "decision");
  model.decisions = [{ ...specimen, key: `ade:${model.id}:${block.id}`,
    report: { id: model.id, block: block.id, version: model.version },
    options: block.opts.map((o, i) => ({ id: String(i), label: o.name.t })) }];
  return model;
}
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
  if (bin === 'python3' && argv[2] === 'pending') return { code: 0, stdout: 'drained' };
  if (argv[3] === 'claim') {
    state.receipt = { ...state.receipt, state: 'claimed', token: 'next', claimed_ms: Date.now(), age_ms: 0,
      route: argv[argv.indexOf('--route') + 1], recipient: JSON.parse(argv[argv.indexOf('--recipient') + 1]) };
    return { code: 0, stdout: 'next' };
  }
  if (argv[3] === 'status') return { code: 0, stdout: JSON.stringify(state.receipt) };
  if (argv[2] === 'view') return state.views.shift();
  if (argv[2] === 'fill') return { code: 0, stdout: JSON.stringify({ submitted_ms: 42, answers: { field: "latest" } }) };
  return { code: 0, stdout: 'sample.new-comment' };
}
export const readTextFile = null, home = () => "/home", terminals = () => state.terminals ?? [];
export const shared = key => state.values.get(key), setShared = (key, value) => state.values.set(key, value);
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
      else if (method === 'child' || method === 'content') append(args[0]);
      else if (method === 'children') args[0].forEach(append);
      else if (method === 'when' && args[0]) return args[1](node);
      else if (method.startsWith('on_')) spec.events.set(method, args.at(-1));
      else spec.styles.set(method, args);
      return node;
    };
  }});
  return node;
}
export const div = () => element(), h_flex = div, v_flex = div, image = div, Button = { new: (id) => element('button').id(id) }, PathBuilder = { stroke: div, fill: div };
export const TextView = { markdown: (id, text) => element('markdown', text).id(id) };
export const Popup = { new: (id, trigger) => element('popup').id(id).child(trigger) };
export const Textarea = { new: () => element('textarea') };
export const TextareaState = { new: ({ value }) => {
  const box = { handlers: {}, value: () => value, set_value: (s) => { value = s; },
    on: (event, handler) => { box.handlers[event] = handler; }, set_auto_grow() {}, release() {},
    focus: () => box.handlers.focus?.(), blur: () => box.handlers.blur?.() };
  return box;
}};
`);
const mocks = { "gpui-kit": host, "gpui-base": host, herdr: host,
  "./agent-delivery.js": new URL("../lib/agent-delivery.js", path).href,
  "./comment-delivery.js": new URL("../lib/agent-delivery.js", path).href,
  "./scroller.js": data(`export class Scroller { setTop(top) { this.top = top; } } export const unzoom = (n) => n;`) };
const moduleURL = (name, transform = (s) => s) => data(transform(readFileSync(new URL(name, path), "utf8"))
  .replace(/from "([^"]+)"/g, (_m, spec) => `from "${mocks[spec] ?? new URL(spec, path).href}"`));
const { createDecisionDeliveries } = await import(moduleURL("../lib/comment-delivery.js"));
mocks["./blocks.js"] = moduleURL("blocks.js");
mocks["./comments.js"] = moduleURL("comments.js", (source) =>
  `import { storage as localStorage } from "herdr";\n${source}`);
const { Comments } = await import(mocks["./comments.js"]);
const { Viewer } = await import(moduleURL("viewer.js"));
const { state, div } = await import(host);
globalThis.window ??= { paint_path: div };
const t = new Proxy({}, { get: (_, token) => String(token) });
const id = (key) => `sample.${key.toString(16).padStart(32, "0")}`;
const [first, other, question, issued, revision, ask, qaAsk, oldPin, loose, anchored, orphan] =
  Array.from({ length: 11 }, (_, i) => id(i + 1));

test("report quick questions stay out of flow and right-click sends only to the targeted decision row", async () => {
  const h = harness(withDecision());
  const block = h.model.decisions[0].report.block;
  const draw = () => h.c.decorate(t, block, null, div().id("card")
    .child(h.c.decorate(t, block, 0, div().id("option"))));
  let ui = draw();
  assert.ok(!texts(ui).includes("근거"));
  const press = (id) => find(draw(), id).events.get("on_mouse_down")({ local_position: { x: 75, y: 22 } }, h.cx);
  press("option");
  ui = draw();
  assert.deepEqual(texts(ui).filter(s => s !== "+" && !s.startsWith("◆")),
    ["질문·의견 남기기", "이해 안 됨", "더 깊게 설명", "예시 보여줘", "근거 확인"]);
  const popup = nodes(ui).find(n => n.type === "popup");
  assert.deepEqual(popup.styles.get("left"), [75]);
  assert.deepEqual(popup.styles.get("top"), [22]);
  assert.ok(popup.styles.has("absolute"));
  assert.equal(h.calls.length, 0);
  assert.equal(h.c.escape(h.cx), true);
  assert.ok(!find(draw(), "pin-menu"));
  press("card");
  find(draw(), "pin-menu").events.get("on_mouse_down_out")({}, h.cx);
  assert.ok(!find(draw(), "pin-menu"));
  press("card");
  const outside = find(draw(), "pin-menu").events.get("on_mouse_down_out");
  press("option");
  outside({}, h.cx); // A late outside event from the old menu must not dismiss the new one.
  hit(draw(), "pin-menu-3", h.cx);
  await h.settle();
  assert.equal(h.calls.length, 1);
  assert.ok(h.calls[0].argv.includes("--block=" + block));
  assert.ok(h.calls[0].argv.includes("--row=0"));
  assert.ok(h.calls[0].argv.includes("--prompt=근거"));
  assert.ok(!find(draw(), "pin-menu"));
  press("card");
  hit(draw(), "pin-menu-compose", h.cx);
  assert.deepEqual(h.c.editor.target.anchor, { block });
  assert.equal(h.calls.length, 1);
});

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
  state.terminals = [];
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
const texts = (root) => nodes(root).flatMap(({ type, source, children }) => [
  ...children.filter((child) => typeof child === "string"),
  ...(type === "markdown" && typeof source === "string" ? [source] : []),
]);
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
  assert.deepEqual(find(h.draw(), change).children, ["변경 요청 보내기"]);
  assert.equal(h.calls.length, 0);
  assert.equal(h.c.escape(h.cx), true);
  hit(h.draw(), change, h.cx);
  hit(h.draw(), change, h.cx, "on_mouse_down_out");
  hit(h.draw(), `history-toggle-${question}`, h.cx);
  assert.deepEqual(find(h.draw(), change).children, ["이 대안으로 변경"]);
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

test("what the work was for stands above the verdict, takes its own room, and is optional", () => {
  const { model, opts } = harness();
  const goal = "보고서를 열지 않고 알아보게 한다. 제목만으로는 구별이 안 됐다.";
  const withGoal = { ...model, head: { ...model.head, goal: { t: goal } } };
  assert.ok(validReport(withGoal, model.id));
  assert.equal(validReport({ ...model, head: { ...model.head, goal: goal } }, model.id), false);
  const [plain, fitted] = [model, withGoal].map((m) => fitOverview(m, 1000, 5000));
  assert.ok(fitted.height > plain.height);
  const draw = (m, fit) => {
    const viewer = new Viewer({ id: m.id }, { width: 1200, height: 700 }, opts);
    viewer.data = { model: m };
    viewer.plan = { variant: "now", fit };
    return texts(viewer.overview(t, 1000));
  };
  const shown = draw(withGoal, fitted);
  const at = shown.indexOf(goal);
  assert.equal(shown[at - 1], "목표");
  assert.ok(at > 0 && at < shown.indexOf(model.head.verdict.t));
  assert.ok(!draw(model, plain).includes("목표"));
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

test("choice card surfaces alternatives when collapsed, pairs rationale with options when expanded, and locks pending switch", () => {
  const model = fixture();
  model.feedback.push({
    id: id(140), entry: other, body: "선택을 바꿔 주세요: 작업 순서 → 먼저 전송", intent: "switch",
    resolved: false, created_ms: 25, version: 1, replies: [],
  });
  const h = harness(model);
  const collapsed = texts(h.draw());
  assert.ok(collapsed.includes("대안 1개"), "collapsed choice shows alternative count");
  assert.ok(collapsed.includes("세 번"), "collapsed choice names alternatives");
  assert.ok(collapsed.includes("변경 요청 중"), "open switch thread marks choice as pending switch");

  // Pending switch marks the requested option and locks duplicate switch clicks.
  hit(h.draw(), `history-toggle-${other}`, h.cx);
  const pendingTree = h.draw();
  assert.equal(find(pendingTree, `history-confirm-${other}:0`), undefined);
  assert.equal(find(pendingTree, `history-option-${other}:0`).events.has("on_click"), false);

  hit(h.draw(), `history-toggle-${first}`, h.cx);
  const openTree = h.draw();
  const openTexts = texts(openTree);
  assert.ok(openTexts.includes("현재 적용"));
  assert.ok(openTexts.includes("선택 이유"));
  assert.ok(openTexts.includes("비추천 이유"));
  // Clicking the alternative card itself arms it; cancel disarms cleanly.
  hit(openTree, `history-option-${first}:0`, h.cx);
  const armedTree = h.draw();
  assert.deepEqual(find(armedTree, `history-confirm-${first}:0`).children, ["변경 요청 보내기"]);
  hit(armedTree, `history-cancel-${first}:0`, h.cx);
  assert.deepEqual(find(h.draw(), `history-confirm-${first}:0`).children, ["이 대안으로 변경"]);
});

test("links: resolves web, file://, home, and workspace-relative paths while guarding external files and blocking executables", () => {
  assert.deepEqual(resolveLinkTarget("https://example.com/pr/12"), { kind: "web", url: "https://example.com/pr/12" });
  assert.deepEqual(resolveLinkTarget("file:///Users/hj/My%20Docs/a.md#L12", { cwd: "/Users/hj/repo" }),
    { kind: "local", path: "/Users/hj/My Docs/a.md", display: "/Users/hj/My Docs/a.md", inWorkspace: false });
  assert.deepEqual(resolveLinkTarget("file:///Users/hj/repo/docs/a.md", { cwd: "/Users/hj/repo" }),
    { kind: "local", path: "/Users/hj/repo/docs/a.md", display: "/Users/hj/repo/docs/a.md", inWorkspace: true });
  assert.deepEqual(resolveLinkTarget("~/notes/log.txt:42", { cwd: "/Users/hj/repo", homeDir: "/Users/hj" }),
    { kind: "local", path: "/Users/hj/notes/log.txt", display: "~/notes/log.txt:42", inWorkspace: false });
  assert.deepEqual(resolveLinkTarget("herdr/hj-artifacts/comments.js:12", { cwd: "/Users/hj/repo" }),
    { kind: "local", path: "/Users/hj/repo/herdr/hj-artifacts/comments.js", display: "herdr/hj-artifacts/comments.js:12", inWorkspace: true });
  assert.equal(resolveLinkTarget("../../etc/passwd", { cwd: "/Users/hj/repo" }).kind, "blocked");
  assert.equal(resolveLinkTarget("/tmp/run.sh", { cwd: "/tmp" }).kind, "blocked");
  assert.equal(resolveLinkTarget("file:///Applications/Evil.app").kind, "blocked");
  assert.equal(resolveLinkTarget("javascript:alert(1)").kind, "blocked");
  assert.deepEqual(resolveLinkTarget("#s1"), { kind: "anchor", fragment: "s1" });
  assert.deepEqual(openLocalCommand("macos", "/tmp/-weird.md"), { cmd: "/usr/bin/open", args: ["--", "/tmp/-weird.md"] });
  assert.deepEqual(openLocalCommand("macos", "/tmp/a.md", { background: true }), { cmd: "/usr/bin/open", args: ["-g", "--", "/tmp/a.md"] });

  const extracted = extractSourceLinks([
    "- [캐시 PR](https://github.com/org/repo/pull/42)",
    "- [위키](https://en.wikipedia.org/wiki/Foo_(bar))",
    "- 검증 기록(slices/S15/evidence/README.md) · 11/28~12/05",
    "- 로컬 로그 file:///Users/hj/My%20Logs/run.log",
    "- 홈 노트 ~/문서/보고서.md",
    "- 코드 herdr/hj-artifacts",
  ].join("\n"));
  assert.deepEqual(extracted.map(({ label, target, kind }) => ({ label, target, kind })), [
    { label: "캐시 PR", target: "https://github.com/org/repo/pull/42", kind: "web" },
    { label: "위키", target: "https://en.wikipedia.org/wiki/Foo_(bar)", kind: "web" },
    { label: "My Logs/run.log", target: "file:///Users/hj/My%20Logs/run.log", kind: "file" },
    { label: "evidence/README.md", target: "slices/S15/evidence/README.md", kind: "file" },
    { label: "문서/보고서.md", target: "~/문서/보고서.md", kind: "file" },
    { label: "herdr/hj-artifacts", target: "herdr/hj-artifacts", kind: "file" },
  ]);
  assert.equal(sectionRole({ level: 3, title: { t: "출처" } }), "sources");
  assert.equal(sectionRole({ level: 2, title: { t: "출처" } }), "sources");
  assert.equal(sectionRole({ level: 3, title: { t: "부록 · 세부 수치" } }), "appendix");
  assert.equal(sectionRole({ level: 2, title: { t: "핵심 결과" } }), "finding");
});

test("decision receipts survive a journal reset; retries and cancellation use the right delivery service", async () => {
  const model = withDecision(), [card] = model.decisions;
  const id = "report.answer";
  card.state = "answered";
  card.answer = { choice: "1", delivery_id: id, delivery: { state: "delivered" } };
  const h = harness(model);
  const thread = { id, replies: [{ id: "report.reply" }] };
  assert.ok(texts(h.c.status(thread, t, "test")).includes("전달됨"));
  const retries = [], canceled = [];
  const journal = (name, key) => ({
    read: () => ({ [key]: { id: key, state: "failed", code: "recipient-ended", claimed: false } }),
    retry: (_location, item) => retries.push([name, item.id]),
    cancel: (_location, ids) => canceled.push([name, ids]),
  });
  h.c.delivery = journal("comment", "report.reply");
  h.c.decisionDelivery = journal("decision", id);
  h.c.inbox = { retry: async (pending) => retries.push(["decision", pending.answer.delivery_id]) };
  h.c.update({ ...model, decisions: [{ ...card, answer: { ...card.answer, delivery: { state: "unclaimed" } } }] }, false);
  h.c.retry(thread, h.cx);
  await h.settle();
  h.c.retry(thread.replies[0], h.cx);
  assert.deepEqual(retries, [["decision", id], ["comment", "report.reply"]]);
  h.c.mutate("delete", thread, h.cx);
  await h.settle();
  assert.deepEqual(h.calls, [], "a delivery ID owned by a decision is not a deletable discussion");
  h.c.mutate("delete", { ...thread, id: "report.feedback" }, h.cx);
  await h.settle();
  const ids = ["report.feedback", "report.reply"];
  assert.deepEqual(canceled, [["comment", ids], ["decision", ids]]);
});

test("decision records stay out of pin numbering, navigation and mutations, including superseded and dismissed records", async () => {
  const model = withDecision(), [question] = model.decisions, block = question.report.block;
  const answer = deliveredCard(question, "unclaimed");
  model.decisions = [answer];
  const pin = { location: { block, row: 0 }, body: "일반 의견", resolved: false, replies: [] };
  model.pins = [
    { ...pin, id: "report.old", outdated: true, decide: { choice: "A" } },
    { ...pin, id: "report.dismiss", decide: { dismissed: true } },
    { ...pin, id: answer.answer.delivery_id }, // older CLI: decision ID, no decide field
    { ...pin, id: "report.ask" },
  ];
  const h = harness(model);
  h.c.openOnly = false;
  assert.deepEqual(h.c.projection.pins.map(p => [p.id, p.number]), [["report.ask", 1]]);
  assert.deepEqual(h.c.projection.outdated, []);
  assert.deepEqual(h.c.history.stream.filter(r => r.kind === "pin").map(r => r.id), ["report.ask"]);
  assert.equal(h.c.history.decisions.length, 1);
  for (const record of model.pins.slice(0, 3)) {
    for (const action of ["resolve", "reopen", "delete"]) {
      h.c.mutate(action, record, h.cx);
      await h.settle();
    }
  }
  assert.deepEqual(h.calls, []);
});

test("expanded decisions show only the current answer's processing results, without pin actions", () => {
  const model = withDecision(), [card] = model.decisions;
  const block = card.report.block, decision = `decision:${block}`;
  const result = (id, body) => ({ id, body, created_ms: 42 });
  const previous = { id: "report.first", location: { block, row: 0 }, decide: { choice: "A" }, resolved: true,
    replies: [result("report.progress", "작업 시작"), result("report.done", "처리결과-811")] };
  const current = { ...previous, id: "report.next", replies: [] };
  const answered = pin => ({ ...card, state: "done", answer: { choice: "0", delivery_id: pin.id } });
  const h = harness({ ...model, pins: [previous], decisions: [answered(previous)] });
  h.c.openOnly = false;
  hit(h.draw(), `history-toggle-${decision}`, h.cx);
  const row = () => ({ spec: find(h.draw(), `history-row-${decision}`) });
  assert.deepEqual(texts(row()).filter(text => ["작업 시작", "처리결과-811"].includes(text)), ["작업 시작", "처리결과-811"]);
  assert.equal(find(h.draw(), `comment-side-${previous.id}`), undefined);
  assert.equal(h.c.projection.pins.length, 0);
  const replace = replies => h.c.update({ ...model, pins: [previous, { ...current, replies }], decisions: [answered(current)] }, false);
  replace([]);
  assert.ok(!texts(row()).includes("처리결과-811"), "a replacement on the same option has a new delivery ID");
  replace([result("report.result", "새 처리 결과")]);
  assert.ok(texts(row()).includes("새 처리 결과"));
  assert.ok(!texts(row()).includes("작업 시작"));
});

test("a same-version decision refresh during form submission leaves the report deliverable", async () => {
  const model = withDecision();
  const h = harness(model);
  const viewer = new Viewer({ id: model.id }, { width: 1000, height: 700 }, h.opts);
  viewer.data = { model };
  viewer.syncFormFromModel(model);
  viewer.persistForm(["field=latest"], h.cx, { submit: true, touched: ["field"] });
  viewer.data = { model: { ...model, decisions: [] } };
  viewer.syncFormFromModel(viewer.model);
  await h.settle();
  assert.equal(viewer.formBusy, false);
  assert.equal(viewer.formSubmitted, true);
  assert.equal(viewer.persistedFormAnswers.field, "latest");
});

function deliveredCard(card, state) {
  return { ...card, state: "answered", answer: {
    choice: null, text: null, delivery_id: "report.form", delivery: {
      state, recipient: null, route: null, claimed_ms: null, age_ms: null, token: null,
      comment: { exists: true, resolved: false, outdated: false },
    },
  } };
}

const ended = { address: "author", created_ms: 5 };
const alternate = { address: "other", created_ms: 10, state: "live", status: "idle", space: "s" };
async function adoptEnded(h, card) {
  const delivery = createDecisionDeliveries().ade;
  state.terminals = [alternate];
  state.receipt = card.answer.delivery;
  delivery.adopt(h.opts.location, [card], h.cx);
  await h.settle();
  return delivery;
}

for (const state of ["unclaimed", "claimed", "sent"]) {
  test(`decision history can reroute a dead recipient after real journal adoption (${state})`, async () => {
    const model = withDecision();
    const card = deliveredCard({ ...model.decisions[0], recipient: ended }, state);
    if (state !== "unclaimed") Object.assign(card.answer.delivery,
      { recipient: ended, route: "notice-file", token: "lease", age_ms: 60_001, claimed_ms: 1 });
    model.decisions = [card];
    model.author = ended;
    const h = harness(model), replacements = [];
    h.c.decisionDelivery = await adoptEnded(h, card);
    // A sent notice is replaced with a new answer; claimable answers must
    // instead reach the transport under their original ID.
    h.c.inbox = state === "sent" ? { retry: async (...args) => replacements.push(args.slice(0, 2)) }
      : createDecisionInbox({
        terminals: () => [alternate], delivery: { ade: h.c.decisionDelivery }, locations: { ade: h.opts.location },
      });
    h.c.update(model, false);
    h.c.syncRecipient(new Map([["other@10", alternate]]), "s", h.cx);
    const button = "retry-side-" + card.answer.delivery_id;
    const row = find(h.draw(), "history-row-decision:" + card.report.block);
    assert.ok(find({ spec: row }, button), "the decision card owns the retry, not a generic pin");
    if (state === "sent") assert.ok(texts(h.draw()).includes("다시 보내기"));
    hit(h.draw(), button, h.cx);
    hit(h.draw(), "recipient-other@10", h.cx);
    hit(h.draw(), button, h.cx);
    await h.settle();
    if (state === "sent") assert.deepEqual(replacements, [[card, alternate]]);
    else {
      const checks = h.calls.filter(({ bin, argv }) => bin === "python3" && argv[2] === "pending");
      assert.deepEqual(checks.map(({ argv }) => argv[4]), state === "claimed" ? [ended.address] : []);
      const sends = h.calls.filter(({ bin }) => bin === "/bin/sh");
      assert.deepEqual(sends.map(({ argv }) => argv.at(-2)), [alternate.address]);
      const item = h.c.decisionDelivery.read(h.opts.location.store)[card.answer.delivery_id];
      assert.equal(item.state, "delivered");
      assert.equal(item.recipient.created_ms, alternate.created_ms);
    }
    assert.equal(h.reloads(), 1);
  });
}

test("closed decision history never shows a pending delivery from an obsolete journal", () => {
  const model = withDecision();
  const card = deliveredCard(model.decisions[0], "unclaimed");
  model.decisions = [{ ...card, state: "done" }];
  const h = harness(model);
  h.c.openOnly = false;
  h.c.decisionItems = { [card.answer.delivery_id]: { state: "queued", label: "old" } };
  assert.ok(!texts(h.draw()).some(text => text.includes("대기 중 · old")));
  h.c.update({ ...model, decisions: [deliveredCard(card, "delivered")] }, false);
  h.c.decisionItems = { [card.answer.delivery_id]: { state: "failed", code: "recipient-ended" } };
  assert.ok(texts(h.draw()).includes("전달됨"));
});

test("an expired form claim can be rerouted after journal adoption and a failure stays visible", async () => {
  const model = withDecision();
  const card = deliveredCard({ ...model.decisions[0], kind: "form", recipient: ended }, "claimed");
  Object.assign(card.answer.delivery, { recipient: ended, token: "old", age_ms: 60_001, claimed_ms: 1 });
  model.decisions = [card];
  model.form = { answers: { memo: "draft" }, submitted_ms: 1 };
  const h = harness(model), calls = [];
  const decisionDelivery = await adoptEnded(h, card);
  const inbox = {
    snapshot: () => ({ cards: [card] }),
    deliverForm: async () => ({ already: true, delivery_id: card.answer.delivery_id }),
    retry: async (saved, recipient) => { calls.push([saved, recipient]); throw Error("delivery failed"); },
  };
  const v = new Viewer({ id: model.id }, { width: 1000, height: 700 }, { ...h.opts, inbox, decisionDelivery });
  v.data = { model };
  v.comments.update(model, false);
  v.syncFormFromModel(model);
  v.comments.choice = { recipient: alternate, isAuthor: false };
  v.formController().onDeliver({}, h.cx);
  await h.settle();
  assert.deepEqual(calls, [[card, alternate]]);
  assert.equal(v.formError, true);
  assert.match(v.formNotice, /delivery failed/);
  assert.equal(v.formSubmitted, true);
});

test("explicit retry sends the existing unclaimed form to the chosen agent, without creating feedback twice", async () => {
  const model = withDecision();
  const form = { ...specimen, kind: "form", key: `ade:${model.id}:form`, report: { id: model.id, block: "f" },
    state: "answered", answer: { delivery_id: null, delivery: null }, recipient: null };
  model.decisions = [form];
  model.form = { answers: { memo: "draft" }, submitted_ms: 1 };
  const h = harness(model), sent = [];
  let issued = false;
  const owner = { adopt() {}, read: () => ({}), send: (_loc, id, recipient) => sent.push([id, recipient.address]),
    async sendAndWait(...args) { this.send(...args); return { state: "delivered" }; } };
  const inbox = createDecisionInbox({
    exec: async (_bin, args) => {
      let result = { v: 1, cards: [] };
      if (args.includes("deliver-form")) {
        result = { already: issued, delivery_id: "report.form" };
        issued = true;
      } else if (args.includes("decision")) {
        result.cards.push(deliveredCard(form, sent.length ? "delivered" : "unclaimed"));
      }
      return { code: 0, stdout: JSON.stringify(result) };
    },
    shared: () => ({}), terminals: () => [],
    delivery: { ade: owner, "hj-team": owner },
    locations: { ade: h.opts.location, "hj-team": { cli: "hj-team", store: "hj-team" } },
  });
  const v = new Viewer({ id: model.id }, { width: 1000, height: 700 }, { ...h.opts, inbox });
  v.data = { model };
  v.comments.update(model, false);
  v.syncFormFromModel(model);
  const click = async () => { v.formController().onDeliver({}, h.cx); await h.settle(); };
  await click();
  await click();
  assert.deepEqual(sent, []);
  assert.match(v.formNotice, /전달 대기/);
  v.comments.choice = { recipient: { address: "alternate", created_ms: 1 }, isAuthor: false };
  await click();
  assert.deepEqual(sent, [["report.form", "alternate"]]);
  await click();
  assert.equal(v.formNotice, "이미 전달됨");
  assert.equal(sent.length, 1);
});

test("unclaimed decisions with no journal or no queued recipient expose a retry, other receipts do not", async () => {
  const model = withDecision();
  const card = deliveredCard(model.decisions[0], "unclaimed");
  model.decisions = [card];
  const h = harness(model), id = card.answer.delivery_id, calls = [];
  h.c.inbox = { retry: async (pending, recipient) => calls.push([pending.answer.delivery_id, recipient.address]) };
  const status = () => h.c.status({ id }, t, "side");
  const button = `retry-side-${id}`;
  for (const item of [null, { state: "queued", recipient: null }]) {
    h.c.decisionItems = item ? { [id]: item } : {};
    assert.ok(texts(status()).includes("다시 시도"));
    hit(status(), button, h.cx);
    await h.settle();
    assert.deepEqual(calls.at(-1), [id, "agent"]);
  }
  assert.equal(calls.length, 2);
  h.c.decisionItems = {};
  for (const state of ["claimed", "sent", "delivered"]) {
    h.c.update({ ...model, decisions: [deliveredCard(card, state)] }, false);
    assert.equal(find(status(), button), undefined);
  }
});

test("viewer uses the common CLI client for replacement and delivers a submitted form once", async () => {
  const model = withDecision();
  const decision = model.decisions[0];
  decision.state = "answered";
  decision.answer = { choice: "1", delivery_id: "report.choice" };
  const form = { ...specimen, kind: "form", state: "answered", key: `ade:${model.id}:form`,
    report: { id: model.id, block: "f" } };
  model.decisions.push(form);
  model.form = { answers: { first: "A", second: "B" }, submitted_ms: 1234 };
  const h = harness(model), writes = [], sent = [];
  const owner = { adopt() {}, send: (_location, id) => sent.push(id) };
  const inbox = createDecisionInbox({
    exec: async (_bin, args) => {
      let result = { v: 1, cards: [] };
      if (args.includes("answer") || args.includes("deliver-form")) {
        writes.push(args);
        result = { already: writes.length === 3, delivery_id: args.includes("answer") ? "report.changed" : "report.form" };
      } else if (args.includes("decision") && writes.length > 1) {
        result.cards.push(deliveredCard(form, "delivered"));
      }
      return { code: 0, stdout: JSON.stringify(result) };
    },
    shared: () => ({}), terminals: () => [{ ...specimen.recipient, state: "live" }],
    delivery: { ade: owner, "hj-team": owner },
    locations: { ade: h.opts.location, "hj-team": { cli: "hj-team", store: "hj-team" } },
  });
  const viewer = new Viewer({ id: model.id }, { width: 1000, height: 700 }, { ...h.opts, inbox });
  viewer.data = { model };
  viewer.comments.update(model, false);
  viewer.syncFormFromModel(model);
  const choose = () => viewer.comments.decisionAction(decision.report.block, 0).choose(h.cx);
  choose(); choose();
  await h.settle();
  assert.deepEqual(writes[0], ["--store", "/fixture", "decision", "answer",
    `${model.id}:${decision.report.block}`, "--rev", decision.rev, "--json", "--choice", "0", "--replace", "report.choice"]);
  const deliver = () => viewer.formController().onDeliver({}, h.cx);
  deliver(); deliver();
  await h.settle();
  assert.equal(writes.length, 2, "overlapping clicks issue one request");
  deliver();
  await h.settle();
  assert.deepEqual(writes.slice(1), Array(2).fill(["--store", "/fixture", "decision", "deliver-form", model.id, "--json"]));
  assert.deepEqual(sent, ["report.changed", "report.form"]);
  assert.equal(viewer.formNotice, "이미 전달됨");
  assert.equal(h.sends.length, 0);
});

test("a direct answer can be retried without losing text or replacing a newer answer", async () => {
  const model = withDecision();
  const h = harness(model), [card] = model.decisions, calls = [];
  h.c.inbox = { answer: async (original, input) => {
    calls.push([original, input]);
    if (calls.length === 1) throw new Error("stale decision");
    return { already: false };
  } };
  h.c.decisionAction(card.report.block, 0).reply(h.cx);
  h.flushFocus();
  const input = h.c.direct.input;
  input.set_value("  보류하고 확인  ");
  hit(h.c.directView(t), "decision-direct-save", h.cx);
  await h.settle();
  assert.match(h.c.error, /stale decision/);
  assert.equal(h.c.direct.input.value(), "  보류하고 확인  ");
  h.c.update({ ...model, decisions: [{ ...card, state: "answered", answer: { delivery_id: "new.id" } }] }, false);
  input.handlers.submit({ secondary: true }, h.cx);
  await h.settle();
  assert.deepEqual(calls, Array(2).fill([card, { text: "보류하고 확인" }]));
  assert.equal(h.c.direct, null);
});

test("a report link waits for measured section offsets before a single jump, in either reading flow", () => {
  const model = withDecision();
  const section = model.sections.find((s) => s.blocks.length > 1);
  const block = section.blocks[1].id;
  for (const stepped of [false, true]) {
    const h = harness(model);
    const view = new Viewer({ id: model.id }, { width: 1100, height: 700 }, { ...h.opts, block });
    view.data = { model };
    view.flow = stepped ? "step" : "scroll";
    view.prepareTarget(stepped);
    if (stepped) assert.equal(view.stepSection, section);
    view.revealTarget(stepped, h.cx);
    assert.equal(view.targetBlock, block);
    view.heights.set("artifact-overview", 250);
    for (const s of model.sections) view.heights.set(s.id, 500);
    view.blockHeights.set(section.blocks[0].id, 127);
    view.revealTarget(stepped, h.cx);
    const base = stepped ? 0 : 274 + model.sections.indexOf(section) * 500;
    assert.equal(view.scroll.top, base + 17 + (section.title ? 34 : 0) + 127 + 12);
    view.scroll.setTop(0);
    view.revealTarget(stepped, h.cx);
    assert.equal(view.scroll.top, 0);
  }
});

test("a question pin never selects an option; view.decisions drives body, history and replacements", async () => {
  const model = withDecision();
  const card = model.decisions[0], block = card.report.block;
  model.pins = [{ id: "sample.ask", body: "왜요?", location: { block, row: 0 }, resolved: false, replies: [] }];
  const h = harness(model);
  const row = () => h.c.history.decisions[0];
  const viewer = new Viewer({ id: model.id }, { width: 1100, height: 700 }, h.opts);
  viewer.comments = h.c;
  const draw = () => {
    viewer.data = { model: h.c.model };
    viewer.syncPlan(960, 700);
    return viewer.renderContent({ t, width: 960, stepped: false, selected: null });
  };
  assert.equal(row().pickedIndex, null);
  assert.equal(h.c.decisionAction(block, 0).sent, false);
  assert.ok(h.c.visibleHistory().some(r => r.id === "sample.ask"));
  const update = (state, choice, delivery_id, text = null) => h.c.update({ ...model,
    decisions: [{ ...card, state, answer: { choice, delivery_id, text } }] }, false);
  update("done", "1", "sample.first");
  assert.equal(row().pickedIndex, 1);
  const done = draw();
  assert.ok(texts(done).includes("선택 완료"));
  assert.deepEqual(find(done, `decision-confirm-${block}:1`).children, ["✓ 선택됨"]);
  assert.equal(h.c.decisionAction(block, 1).sent, true);
  assert.equal(h.c.decisionAction(block, 0).sent, false);
  const calls = [];
  h.c.inbox = { answer: async (card, input) => calls.push(input) };
  const choose = () => h.c.decisionAction(block, 0).choose(h.cx);
  choose();
  update("answered", null, "sample.next", "새 계획");
  assert.equal(row().pickedIndex, null);
  assert.ok(texts(h.draw()).includes("새 계획"));
  assert.ok(texts(draw()).includes("새 계획"));
  assert.equal(h.c.decisionAction(block, 0).armed, false, "external answer invalidates the staged replacement");
  choose(); choose();
  await h.settle();
  assert.deepEqual(calls, [{ choice: "0", replace: "sample.next" }]);
  update("dismissed", null, "sample.excluded");
  assert.ok(!h.c.history.title.includes("선택 대기"));
  h.c.openOnly = false;
  assert.ok(texts(h.draw()).includes("제외됨"));
  assert.ok(texts(draw()).includes("제외됨"));
  assert.ok(!texts(draw()).includes("결정 필요 1"));
  choose(); choose();
  await h.settle();
  assert.deepEqual(calls.at(-1), { choice: "0", replace: "sample.excluded" });
});

test("viewer: source links support click, Cmd-click background open, right-click copy, external file consent, appendix toggle, states filter, and decision row click", async () => {
  const model = withDecision();
  model.author = { ...model.author, cwd: "/Users/hj/repo" };
  model.sections.splice(model.sections.length - 1, 0, {
    id: "s-app", level: 3, title: { t: "부록" },
    blocks: [{ id: "b-app", kind: "prose", title: null, ln: [64, 66], md: "보조 세부 기록이다.", sub: "p", marks: [] }],
  });
  const sourceSection = model.sections.at(-1);
  sourceSection.blocks[0].md = "- [PR 링크](https://example.com/pr/1)\n- 로컬 파일 herdr/hj-artifacts/viewer.js\n- 외부 로그 /tmp/outside.log";

  const h = harness(model);
  const openedUrls = [], copied = [];
  h.cx.open_url = (url) => openedUrls.push(url);
  h.cx.write_to_clipboard = (text) => copied.push(text);
  const inspectPath = async (p, cwd) => {
    if (p.endsWith("/escape-link.txt")) return { realPath: "/etc/hosts", realCwd: cwd, isRegularFile: true, mode: 0o100644, verified: true };
    if (p.endsWith("/exec-no-ext")) return { realPath: p, realCwd: cwd, isRegularFile: true, mode: 0o100755, verified: true };
    return { realPath: p, realCwd: cwd, isRegularFile: true, mode: 0o100644, verified: true };
  };
  const viewer = new Viewer({ id: model.id }, { width: 1100, height: 700 },
    { ...h.opts, homeDir: "/Users/hj", platform: "macos", inspectPath });
  viewer.data = { model };
  viewer.comments = h.c;
  viewer.syncPlan(960, 700);
  const drawDoc = () => viewer.renderContent({ t, width: 960, stepped: false, selected: null });

  let doc = drawDoc();
  // Appendix starts collapsed; toggling opens it, and jumpBlock auto-expands it.
  assert.equal(find(doc, "artifact-body-s-app-block-b-app"), undefined);
  hit(doc, "artifact-appendix-toggle-s-app", h.cx);
  doc = drawDoc();
  assert.ok(find(doc, "artifact-body-s-app-block-b-app"));
  hit(doc, "artifact-appendix-toggle-s-app", h.cx);
  assert.equal(find(drawDoc(), "artifact-body-s-app-block-b-app"), undefined);
  viewer.jumpBlock("b-app", h.cx);
  assert.ok(find(drawDoc(), "artifact-body-s-app-block-b-app"));

  // Source links: click web URL, Cmd-click workspace file (background -g), right-click copies address.
  hit(doc, `artifact-source-link-${sourceSection.id}-0`, h.cx);
  assert.deepEqual(openedUrls, ["https://example.com/pr/1"]);
  find(doc, `artifact-source-link-${sourceSection.id}-1`).events.get("on_click")({ modifiers: { platform: true } }, h.cx);
  await h.settle();
  assert.equal(h.calls.at(-1).bin, "/usr/bin/open");
  assert.deepEqual(h.calls.at(-1).argv, ["-g", "--", "/Users/hj/repo/herdr/hj-artifacts/viewer.js"]);
  hit(doc, `artifact-source-link-${sourceSection.id}-1`, h.cx, "on_mouse_down");
  assert.deepEqual(copied, ["herdr/hj-artifacts/viewer.js"]);

  // External file outside workspace requires explicit confirmation (Esc cancels; confirm opens).
  const beforeExternal = h.calls.length;
  hit(doc, `artifact-source-link-${sourceSection.id}-2`, h.cx);
  await h.settle();
  assert.equal(h.calls.length, beforeExternal);
  assert.equal(viewer.pendingLink?.target.path, "/tmp/outside.log");
  assert.equal(viewer.move("escape", h.cx), true);
  assert.equal(viewer.pendingLink, null);
  hit(doc, `artifact-source-link-${sourceSection.id}-2`, h.cx);
  await h.settle();
  viewer.openLink(viewer.pendingLink.rawUrl, h.cx, { confirmed: true });
  await h.settle();
  assert.deepEqual(h.calls.at(-1).argv, ["--", "/tmp/outside.log"]);

  // Symlink escaping workspace requires explicit consent showing the real target; executable bit is blocked.
  const beforeSymlink = h.calls.length;
  viewer.openLink("escape-link.txt", h.cx);
  await h.settle();
  assert.equal(h.calls.length, beforeSymlink);
  assert.equal(viewer.pendingLink?.target.path, "/etc/hosts");
  viewer.move("escape", h.cx);

  viewer.openLink("exec-no-ext", h.cx);
  await h.settle();
  assert.equal(h.calls.length, beforeSymlink);
  assert.ok(viewer.linkError?.includes("실행 파일"));

  // Blocked path traversal surfaces linkError without invoking exec.
  const beforeBlocked = h.calls.length;
  viewer.openLink("../../etc/passwd", h.cx);
  assert.equal(h.calls.length, beforeBlocked);
  assert.ok(viewer.linkError);

  // Interactive ::states band filtering preserves wire row IDs and resets cleanly.
  const statesBlock = model.sections.flatMap((s) => s.blocks).find((b) => b.kind === "states");
  const statesSec = model.sections.find((s) => s.blocks.includes(statesBlock));
  const statesPrefix = `artifact-body-${statesSec.id}-block-${statesBlock.id}`;
  hit(drawDoc(), `${statesPrefix}-group-2`, h.cx);
  const filtered = drawDoc();
  assert.equal(find(filtered, `${statesPrefix}-row-0`), undefined);
  assert.ok(find(filtered, `${statesPrefix}-row-2`));
  hit(filtered, `${statesPrefix}-filter-clear`, h.cx);
  assert.ok(find(drawDoc(), `${statesPrefix}-row-0`));

  // Scroll mode renders a compact clickable TOC with right-aligned action badges (`결정 필요 1`) and NO duplicate decision card in overview.
  // Step mode (step 0) still renders the interactive overview decision card without colliding with body IDs.
  const decBlock = model.sections.flatMap((s) => s.blocks).find((b) => b.kind === "decision");
  const decSec = model.sections.find((s) => s.blocks.includes(decBlock));
  const answers = [];
  h.c.inbox = { answer: async (card, input) => answers.push([card, input]) };
  h.c.choice = null; // Decisions can be saved after the author ended.
  assert.ok(h.c.historyTitle(model).includes("선택 대기 1"), `title=${h.c.historyTitle(model)}`);
  const decRowId = `artifact-body-${decSec.id}-block-${decBlock.id}-row-0`;
  const decBtn = `decision-confirm-${decBlock.id}:0`;
  const overviewBtn = `overview-decision-confirm-${decBlock.id}:0`;
  const initialDoc = drawDoc();
  assert.ok(find(initialDoc, "artifact-overview-toc"), "scroll mode renders compact TOC");
  assert.ok(texts({ spec: find(initialDoc, "artifact-overview-toc") }).includes("결정 필요 1"), "TOC shows right-aligned 결정 필요 1 badge");
  assert.ok(find(initialDoc, decBtn), "body decision button should render once");
  assert.equal(find(initialDoc, overviewBtn), undefined, "scroll mode must not duplicate decision card in overview");
  assert.ok(texts(initialDoc).includes("직접 선택"));

  const stepOverview = viewer.renderContent({ t, width: 1000, stepped: true, selected: null });
  assert.ok(find(stepOverview, overviewBtn), "step mode step 0 still renders interactive overview decision card");

  // History sidebar shows the pending ::decision at the top of All and Choices, expanded by default.
  h.c.filter = "Choices";
  const sideChoices = h.c.sidebar(t, 340, false);
  const sideBtn = `history-decision-confirm-${decBlock.id}:1`;
  assert.ok(find(sideChoices, `history-row-decision:${decBlock.id}`), "decision card appears in History Choices");
  assert.ok(find(sideChoices, sideBtn), "pending decision is expanded by default in History sidebar");
  hit(sideChoices, sideBtn, h.cx);
  const sideArmed = h.c.sidebar(t, 340, false);
  assert.deepEqual(find(sideArmed, sideBtn).children, ["선택 확정 · 보내기"]);
  assert.ok(find(sideArmed, `history-decision-cancel-${decBlock.id}:1`));
  assert.ok(!texts(sideArmed).some((text) => /^확정하면 .*전달/.test(text)));
  h.c.clearHistoryArm(h.cx);

  hit(drawDoc(), decRowId, h.cx);
  const armedDoc = drawDoc();
  assert.ok(find(armedDoc, `decision-preview-${decBlock.id}:0`), "staging a decision shows before-confirm impact preview");
  assert.deepEqual(find(armedDoc, decBtn).children, ["선택 확정 · 보내기"]);
  assert.ok(find(armedDoc, `decision-cancel-${decBlock.id}:0`));
  assert.ok(!texts(armedDoc).some((text) => /^확정하면 .*전달/.test(text)));
  hit(armedDoc, decBtn, h.cx);
  await h.settle();
  assert.deepEqual(answers, [[model.decisions[0], { choice: "0" }]]);
  assert.equal(h.reloads(), 1);
  assert.ok(!h.calls.some(({ argv }) => argv.includes("comment")), "decision is never a generic pin");
});
