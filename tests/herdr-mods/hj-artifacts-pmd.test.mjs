import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { validReport } from "../../herdr/hj-artifacts/report-schema.js";

const data = (src) => `data:text/javascript;base64,${Buffer.from(src).toString("base64")}`;
const path = new URL("../../herdr/hj-artifacts/", import.meta.url);
const host = data(`
export const state = { calls: [], handlers: [], values: new Map() };
export const storage = {
  getItem: (key) => state.values.get(key) ?? null,
  setItem: (key, value) => state.values.set(key, value),
  removeItem: (key) => state.values.delete(key),
};
export async function exec(bin, argv) {
  state.calls.push({ bin, argv });
  for (let i = state.handlers.length - 1; i >= 0; i--) {
    const res = state.handlers[i](bin, argv);
    if (res) return res;
  }
  return { code: 0, stdout: "", stderr: "" };
}
export const readTextFile = null;
export const terminals = () => [];
export class View {}
export function element(type = "div", source) {
  const spec = { type, source, id: null, children: [], styles: new Map(), events: new Map(), highlights: [], attached: false };
  const append = (child) => {
    if (child?.spec) { if (child.spec.attached) throw Error("element already attached: " + child.spec.id); child.spec.attached = true; }
    spec.children.push(child);
  };
  const node = new Proxy({}, { get(_target, method) {
    if (method === "spec") return spec;
    if (method === "then") return undefined;
    return (...args) => {
      if (spec.attached) throw Error("cannot change attached element: " + spec.id);
      if (method === "id") spec.id = args[0];
      else if (method === "child") append(args[0]);
      else if (method === "children") args[0].forEach(append);
      else if (method === "when" && args[0]) return args[1](node);
      else if (method === "highlight_range") spec.highlights.push(args);
      else if (method.startsWith("on_")) spec.events.set(method, args.at(-1));
      else spec.styles.set(method, args);
      return node;
    };
  }});
  return node;
}
export const div = () => element(), h_flex = div, v_flex = div, image = div;
export const Button = { new: (id) => element("button").id(id) };
export const Popup = { new: (id, trigger) => element("popup").id(id).child(trigger) };
export const PathBuilder = { stroke: div, fill: div };
export const TextView = { markdown: (id, text) => element("markdown", text).id(id) };
export const Textarea = { new: () => element("textarea") };
export const TextareaState = { new: ({ value }) => {
  const box = { handlers: {}, value: () => value, set_value: (s) => { value = s; },
    on: (event, handler) => { box.handlers[event] = handler; }, set_auto_grow() {}, release() {},
    focus: () => box.handlers.focus?.(), blur: () => box.handlers.blur?.() };
  return box;
}};
`);
const mocks = {
  "gpui-kit": host,
  "gpui-base": host,
  herdr: host,
  "./agent-delivery.js": new URL("../lib/agent-delivery.js", path).href,
  "./comment-delivery.js": data(`export const canRetryDelivery = () => false, deliveryRecoveryAt = () => null, needsDeliveryStatus = () => false;`),
  "./scroller.js": data(`export class Scroller { setTop(top) { this.top = top; } } export const unzoom = (n) => n;`),
};
const moduleURL = (name, transform = (s) => s) => data(transform(readFileSync(new URL(name, path), "utf8"))
  .replace(/from "([^"]+)"/g, (_m, spec) => `from "${mocks[spec] ?? new URL(spec, path).href}"`));
mocks["./blocks.js"] = moduleURL("blocks.js");
mocks["./comments.js"] = moduleURL("comments.js", (source) => `import { storage as localStorage } from "herdr";\n${source}`);

const { renderBlock, typed } = await import(mocks["./blocks.js"]);
const { Viewer } = await import(moduleURL("viewer.js"));
const { state, div } = await import(host);
globalThis.window ??= { paint_path: div };

const theme = {
  foreground: "#e5e5e5",
  muted: "#a0a0a0",
  dim: "#707070",
  border: "#303030",
  background: "#161616",
  surface: "#1f1f1f",
  raised: "#262626",
  selected: "#2b3b52",
  hover: "#2d2d2d",
  accent: "#60a5fa",
  solid: "#3b82f6",
  solid_foreground: "#ffffff",
  input: "#404040",
  ansi1: "#ef4444",
  ansi2: "#22c55e",
  ansi3: "#f59e0b",
  working: "#eab308",
  blocked: "#ef4444",
};

function walk(node, visit) {
  const spec = node?.spec;
  if (!spec) return;
  visit(spec);
  for (const child of spec.children) walk(child, visit);
}

function texts(node) {
  const out = [];
  walk(node, (s) => {
    for (const c of s.children) if (typeof c === "string") out.push(c);
  });
  return out;
}

function find(node, id) {
  let hit;
  walk(node, (s) => { if (!hit && s.id === id) hit = s; });
  return hit;
}

function makeCx() {
  const tasks = [];
  return {
    cx: {
      notify() {},
      stop_propagation() {},
      spawn(fn) { tasks.push(fn({ notify() {} })); },
      timer: { after(_ms, fn) { fn({ notify() {} }); } },
    },
    async settle() {
      while (tasks.length) {
        const next = tasks.splice(0);
        await Promise.all(next);
      }
    },
  };
}

test("rich table validates schema, renders merged spans, monospace numbers, and verified formula badge", () => {
  const tableBlock = {
    id: "b-tbl",
    kind: "table",
    title: "월별 비용",
    ln: [10, 20],
    header_columns: 1,
    verified_formulas: 2,
    caption: { t: "부가세 포함" },
    cols: [
      { name: "item", type: "text", decimals: 0, unit: null, align: "left", formula: null },
      { name: "qty", type: "number", decimals: 0, unit: null, align: "right", formula: null },
      { name: "net", type: "number", decimals: 2, unit: "KRW", align: "right", formula: "qty * 100" },
    ],
    head_rows: [{
      name: null, formula: null, sum: false,
      cells: [
        { text: { t: "항목" }, colspan: 1, rowspan: 1, covered: false, formula: null },
        { text: { t: "수량" }, colspan: 1, rowspan: 1, covered: false, formula: null },
        { text: { t: "금액" }, colspan: 1, rowspan: 1, covered: false, formula: null },
      ],
    }],
    rows: [
      {
        name: null, formula: null, sum: false,
        cells: [
          { text: { t: "서버" }, colspan: 1, rowspan: 1, covered: false, formula: null },
          { text: { t: "4" }, colspan: 1, rowspan: 1, covered: false, formula: null },
          { text: { t: "400.00" }, colspan: 1, rowspan: 1, covered: false, formula: "qty * 100" },
        ],
      },
      {
        name: "total", formula: "sum(above)", sum: true,
        cells: [
          { text: { t: "합계" }, colspan: 2, rowspan: 1, covered: false, formula: null },
          { text: { t: "" }, colspan: 1, rowspan: 1, covered: true, formula: null },
          { text: { t: "400.00" }, colspan: 1, rowspan: 1, covered: false, formula: "sum(above)" },
        ],
      },
    ],
  };
  const model = {
    schema: 1, id: "pmd-1", version: 1, published_ms: 1000,
    author: { address: null, created_ms: null, machine: null, name: null, app: null, model: null, cwd: "/repo" },
    head: { title: { t: "비용 표" }, status: "info", status_label: "설명", verdict: { t: "검증 완료" }, ask: null, risk: null, gaps: [] },
    overview: { todo: null, sections: [] },
    sections: [{ id: "s1", level: 2, title: { t: "비용 표" }, blocks: [tableBlock] }],
    pins: [], feedback: [], history: [], warnings: [],
  };
  assert.equal(validReport(model, "pmd-1"), true);

  const rendered = renderBlock(tableBlock, { prefix: "body", t: theme, width: 640 });
  const allTexts = texts(rendered);
  assert.ok(allTexts.includes("✓ 수식 2건 검증됨"));
  assert.ok(allTexts.includes("400.00"));
  assert.ok(allTexts.includes("KRW"));
  assert.ok(allTexts.includes("부가세 포함"));

  // Inline :mark[...] highlight pill renders cleanly inside typed() text.
  const pillNode = typed({ t: "적중률 94.2% 달성", marks: [[4, 9, "hl"]] }, "hl-1", theme);
  assert.ok(texts(pillNode).includes("94.2%"));
});

test("interactive ::form saves choices/checkboxes via ade fill and highlights save without agent delivery", async () => {
  state.calls.length = 0;
  state.handlers.length = 0;
  let savedAnswers = {};
  let submittedMs = null;
  state.handlers.push((_bin, argv) => {
    if (argv.includes("fill")) {
      const dash = argv.indexOf("--");
      for (const pair of argv.slice(dash + 2)) {
        const idx = pair.indexOf("=");
        const k = pair.slice(0, idx), v = pair.slice(idx + 1);
        if (!v) delete savedAnswers[k];
        else if (k === "features") savedAnswers[k] = v.split(",");
        else savedAnswers[k] = v;
      }
      if (argv.includes("--submit")) submittedMs = 123456;
      return { code: 0, stdout: JSON.stringify({ version: 1, updated_ms: 123456, submitted_ms: submittedMs, answers: savedAnswers }), stderr: "" };
    }
    if (argv.includes("--highlight")) {
      return { code: 0, stdout: "pmd-2.h1", stderr: "" };
    }
    return null;
  });

  const formBlock = {
    id: "b-form",
    kind: "form",
    title: "스타일 투표",
    ln: [20, 26],
    submit: "투표 제출",
    fields: [
      {
        name: "layout", kind: "choice", label: { t: "선호하는 안" }, placeholder: null,
        options: [
          { value: "A", label: "안 A: 밀도형", desc: "요약과 수식표 중심" },
          { value: "B", label: "안 B: 서사형", desc: "흐름과 하이라이트 중심" },
        ],
      },
      {
        name: "features", kind: "check", label: { t: "유용한 기능" }, placeholder: null,
        options: [
          { value: "formula", label: "표 수식 검증", desc: null },
          { value: "mark", label: "인라인 마크", desc: null },
        ],
      },
    ],
  };
  const proseBlock = {
    id: "b-prose",
    kind: "prose",
    title: null,
    ln: [10, 12],
    sub: "p",
    md: "캐시 적중률은 94.2%로 확인됐다.",
    marks: [[8, 13, "hl"]],
  };
  const model = {
    schema: 1, id: "pmd-2", version: 1, published_ms: 1000,
    author: { address: null, created_ms: null, machine: null, name: null, app: null, model: null, cwd: "/repo" },
    head: { title: { t: "투표 보고서" }, status: "needs-decision", status_label: "결정 필요", verdict: { t: "안을 선택해 주세요." }, ask: { t: "투표 완료" }, risk: null, gaps: [] },
    overview: { todo: null, sections: [{ section: "s1", rank: 1, lead: null, folded: [], show: [{ block: "b-form", as: "full" }] }] },
    sections: [{ id: "s1", level: 2, title: { t: "투표" }, blocks: [proseBlock, formBlock] }],
    pins: [{
      id: "pmd-2.h0", kind: "highlight", version: 1, created_ms: 900, body: "", resolved: false, replies: [],
      anchor: { block: "b-prose", quote: "94.2%", range: { start: 8, end: 13 } },
      location: { block: "b-prose", quote: "94.2%", range: { start: 8, end: 13 } },
      outdated: false,
    }],
    feedback: [], history: [], warnings: [],
    form: { version: 1, updated_ms: 0, submitted_ms: null, answers: {} },
  };
  assert.equal(validReport(model, "pmd-2"), true);

  let delivered = 0;
  const { cx, settle } = makeCx();
  const viewer = new Viewer({ id: "pmd-2" }, { width: 1000, height: 700 }, {
    location: { cli: "/bin/ade", store: "/tmp/store" },
    delivery: { read: () => ({}), enqueue() { delivered++; } },
    focus() {}, reload() {}, go() {},
  });
  viewer.data = { model };
  viewer.dataLocation = { cli: "/bin/ade", store: "/tmp/store" };
  viewer.comments.syncModel(model);
  viewer.comments.update(model, false);
  viewer.syncFormFromModel(model);
  viewer.syncPlan(900, 700);

  // Guard against GPUI crash: rendering a form with a text field must NEVER call TextareaState.new() during render!
  let createdDuringRender = false;
  formBlock.fields.push({ name: "note", kind: "field", label: { t: "추가 메모" }, options: [], placeholder: "자유 입력" });
  viewer.syncFormFromModel(model);
  assert.ok(viewer.formInputs.has("note"), "TextareaState must be pre-created during syncFormFromModel, not render");

  // Render full document: submit button MUST be disabled until required choice is picked!
  let doc = viewer.renderContent({ t: theme, width: 900, stepped: false, selected: null });
  const submitBefore = find(doc, "artifact-body-s1-block-b-form-submit");
  assert.equal(submitBefore.events.has("on_click"), false, "submit disabled while required choice unanswered");

  const choiceA = find(doc, "artifact-body-s1-block-b-form-choice-layout-0");
  assert.ok(choiceA, "choice A card should render with scoped ID");
  choiceA.events.get("on_click")({}, cx);
  await settle();
  assert.equal(savedAnswers.layout, "A");

  doc = viewer.renderContent({ t: theme, width: 900, stepped: false, selected: null });
  find(doc, "artifact-body-s1-block-b-form-check-features-0").events.get("on_click")({}, cx);
  await settle();
  assert.deepEqual(savedAnswers.features, ["formula"]);

  // Submit saves locally without silently delivering to an agent!
  doc = viewer.renderContent({ t: theme, width: 900, stepped: false, selected: null });
  find(doc, "artifact-body-s1-block-b-form-submit").events.get("on_click")({}, cx);
  await settle();
  assert.equal(viewer.formSubmitted, true);
  assert.equal(submittedMs, 123456);
  assert.equal(delivered, 0, "submit must never silently send to an agent");

  // Author inline :mark[...] uses cool accent tint while passive highlight pin uses warm amber tint.
  const proseView = find(doc, "artifact-body-s1-block-b-prose-md");
  assert.ok(proseView.highlights.some(([, , fill]) => fill === "#60a5fa26"), `author mark=${JSON.stringify(proseView.highlights)}`);
  assert.ok(proseView.highlights.some(([, , fill]) => fill === "#f59e0b38"), `user highlight=${JSON.stringify(proseView.highlights)}`);

  // Failed form save rolls back optimistic answer and surfaces error.
  state.handlers.push((_bin, argv) => argv.includes("fill") ? { code: 1, stdout: "", stderr: "disk full" } : null);
  doc = viewer.renderContent({ t: theme, width: 900, stepped: false, selected: null });
  find(doc, "artifact-body-s1-block-b-form-choice-layout-1").events.get("on_click")({}, cx);
  await settle();
  assert.equal(viewer.formAnswers.layout, "A", "failed choice save must roll back to persisted answer");
  assert.equal(viewer.formError, true);
  state.handlers.pop();

  viewer.comments.onSelection(proseBlock, { range: { start: 0, end: 6 } }, cx);
  doc = viewer.renderContent({ t: theme, width: 900, stepped: false, selected: null });
  const hlBtn = find(doc, "pin-highlight-b-prose");
  assert.ok(hlBtn, "형광펜 button should appear when prose text is selected");
  hlBtn.events.get("on_click")({}, cx);
  await settle();
  assert.ok(state.calls.some((c) => c.argv.includes("--highlight")));
  assert.equal(delivered, 0);

  // Header verdict selection: selecting a phrase inside `head.verdict` shows the inline selection bar,
  // survives TextView blur-on-mousedown, opens the inline composer quoting the phrase, and jumps to top.
  model.head.verdict = { t: "월 $211.20 순증 비용의 갈림길이다.", marks: [] };
  model.pins.push({
    id: "pmd-2.hv1", kind: "pin", version: 1, created_ms: 950, body: "순증 비용이 뭐야?", resolved: false, replies: [],
    anchor: { block: "head:verdict", quote: "순증 비용의 갈림길이다", range: { start: 10, end: 22 } },
    location: { block: "head:verdict", quote: "순증 비용의 갈림길이다", range: { start: 10, end: 22 } },
    outdated: false,
  });
  viewer.comments.syncModel({ ...model });
  assert.equal(viewer.comments.projection.outdated.length, 0, "head:verdict pin must be placed, not outdated");
  assert.equal(viewer.comments.projection.placed[0].location.block, "head:verdict");

  const headVerdict = { id: "head:verdict", kind: "head", md: model.head.verdict.t };
  viewer.comments.onSelection(headVerdict, { range: { start: 10, end: 22 } }, cx);
  doc = viewer.renderContent({ t: theme, width: 900, stepped: false, selected: null });
  assert.ok(find(doc, "selection-bar-head:verdict"), "selection bar should appear under head:verdict");
  const askBtn = find(doc, "selection-comment-head:verdict");
  assert.ok(askBtn, "질문·의견 달기 button should appear in selection bar");

  // Simulate GPUI mousedown -> TextView blur -> on_selection_change(null) -> click race!
  const delayed = [];
  const timedCx = { ...cx, timer: { after: (_ms, fn) => delayed.push(fn) } };
  askBtn.events.get("on_mouse_down")({}, timedCx);
  viewer.comments.onSelection(headVerdict, null, timedCx);
  assert.ok(viewer.comments.selection, "holdSelection must keep selection alive through blur before click");
  askBtn.events.get("on_click")({}, timedCx);
  assert.equal(viewer.comments.editor?.target?.kind, "pin");
  assert.equal(viewer.comments.editor?.target?.anchor?.block, "head:verdict");
  assert.equal(viewer.comments.editor?.target?.anchor?.quote, "순증 비용의 갈림길이다");
  viewer.comments.endEdit(cx);
  for (const fn of delayed) fn();

  // `c` shortcut also opens pin composer for an active head:verdict selection, and jumpBlock returns to top.
  viewer.comments.onSelection(headVerdict, { range: { start: 10, end: 22 } }, cx);
  viewer.move("c", cx);
  assert.equal(viewer.comments.editor?.target?.anchor?.block, "head:verdict");
  viewer.scroll.top = 420;
  viewer.jumpBlock("head:verdict", cx);
  assert.equal(viewer.scroll.top, 0);
  viewer.comments.endEdit(cx);

  // Typing `done` (including shortcut letters n/p/c/f/h/r/g/e/0) in a ::form textarea must NEVER be swallowed!
  const noteInput = viewer.formInputs.get("note");
  noteInput.focus();
  assert.equal(viewer.textFocused(), true);
  for (const key of ["d", "o", "n", "e", "p", "c", "f", "h", "r", "g", "0", "space"]) {
    assert.equal(viewer.move(key, cx), false, `form textarea must not swallow key '${key}'`);
  }
  assert.equal(viewer.move("escape", cx), true, "escape blurs focused form textarea");
  assert.equal(viewer.textFocused(), false);
});
