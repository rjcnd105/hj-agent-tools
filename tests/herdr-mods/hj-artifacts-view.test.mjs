import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { test } from "node:test";
import { compareRows, faceStatsStart, fitOverview, mediaPath, overviewOrder, sectionTarget, tocBadges, traceRows, viewArgs } from "../../herdr/hj-artifacts/view-model.js";

const dir = new URL("../../crates/ade/tests/golden/", import.meta.url);
const files = readdirSync(dir).filter((file) => file.endsWith(".view.json"));
assert.ok(files.length > 0, "ADE golden corpus is required");
const models = files.map((file) => [file, JSON.parse(readFileSync(new URL(file, dir), "utf8"))]);

const data = (src) => `data:text/javascript;base64,${Buffer.from(src).toString("base64")}`;
// Behave like the fluent host builders (including executing conditional children).
const host = data(`
export function element(type, source) {
  const state = { type, source, id: null, children: [], highlights: [], styles: [] };
  const node = new Proxy({}, { get(_target, key) {
    if (key === "recording") return state;
    if (key === "then") return undefined;
    if (key === "id") return (id) => { state.id = id; return node; };
    if (key === "children") return (items) => { state.children.push(...items); return node; };
    if (key === "child") return (child) => { state.children.push(child); return node; };
    if (key === "when") return (yes, fn) => yes ? fn(node) : node;
    if (key === "highlight_range") return (...range) => { state.highlights.push(range); return node; };
    return (...args) => { state.styles.push([key, ...args]); return node; };
  }});
  return node;
}
export class View {}
export const div = () => element("div"), image = (src) => element("image", src);
export const h_flex = div, v_flex = div;
export const Button = { new: (id) => element("button").id(id) };
export const PathBuilder = { stroke: div, fill: div };
export const TextView = { markdown: (_id, src) => element("markdown", src) };
export const Textarea = { new: () => element("textarea") };
export const TextareaState = { new: ({ value = "" } = {}) => ({ value: () => value, set_value: (s) => { value = s; }, on() {}, set_auto_grow() {}, release() {} }) };
`);
const viewSource = new URL("../../herdr/hj-artifacts/blocks.js", import.meta.url);
const blocksModule = data(readFileSync(viewSource, "utf8")
  .replace(/from "gpui-(kit|base)"/g, `from "${host}"`)
  .replace(/from "(\.\/[^"]+)"/g, (_m, spec) => `from "${new URL(spec, viewSource).href}"`));
const { renderBlock } = await import(blocksModule);
const { renderFace } = await import(data(readFileSync(new URL("./card-face.js", viewSource), "utf8")
  .replace(/from "gpui-(kit|base)"/g, `from "${host}"`)
  .replace('from "./blocks.js"', `from "${blocksModule}"`)
  .replace('from "./model.js"', `from "${new URL("./model.js", viewSource).href}"`)));
const { element } = await import(host);
globalThis.window = { paint_path: () => element("path") };
const t = Object.fromEntries(["accent", "ansi1", "ansi2", "ansi3", "border", "dim", "foreground", "muted", "raised", "selected", "surface"]
  .map((key, i) => [key, `#11111${i.toString(16)}`]));
function children(node) {
  if (!node?.recording) return [];
  return [node.recording, ...node.recording.children.flatMap(children)];
}
function draw(block, mode, width = 1040) {
  const node = renderBlock(block, { t, width, prefix: "test", mode, overview: mode != null });
  return children(node);
}

for (const [file, model] of models) test(`${file}: render every block and fit ranked overview at 1040 and 760`, () => {
  assert.equal(model.schema, 1);
  assert.ok(model.sections.length);
  for (const block of model.sections.flatMap((s) => s.blocks)) {
    const nodes = draw(block);
    assert.equal(nodes[0].id, `test-block-${block.id}`);
    if (block.kind === "prose") {
      const md = nodes.find((n) => n.type === "markdown");
      assert.equal(md.source, block.md);
      assert.deepEqual(md.highlights.map(([a, b]) => [a, b]), block.marks.map(([a, b]) => [a, b]));
    }
    if (block.kind === "trace" && block.path?.edges.length) assert.ok(nodes.some((n) => n.type === "path"));
    if (block.kind === "image" && block.src) assert.ok(nodes.some((n) => n.type === "image" && n.source === mediaPath(block.src)));
  }
  for (const width of [1040, 760]) {
    const fit = fitOverview(model, width, 800);
    assert.ok(fit.height <= 800, `estimated ${fit.height}px at width ${width}`);
    const foldOrder = model.overview.sections.filter((s) => s.show.length).sort((a, b) => b.rank - a.rank).map((s) => s.section);
    assert.deepEqual(fit.folded, foldOrder.slice(0, fit.folded.length));
    const forced = fitOverview(model, width, 800, fit.folded.length + 1);
    assert.deepEqual(forced.folded, foldOrder.slice(0, fit.folded.length + 1));
    const picked = fit.groups.flatMap((g) => g.blocks);
    assert.ok(picked.filter((b) => b.todo).length <= 1);
    for (const g of fit.groups) assert.deepEqual(g.blocks.map(({ block, mode }) => ({ block: block.id, as: mode })),
      g.collapsed ? [] : model.overview.sections.find((s) => s.section === g.section).show);
    for (const { block, mode, todo } of picked) {
      draw(block, mode, width);
      if (todo) draw(todo, "compact", width);
    }
  }
});

test("overview variants keep document order; leads draws only the rank-one selection and no paired todo", () => {
  assert.deepEqual(overviewOrder("now"), ["goal", "verdict", "ask", "risk", "sections", "gaps"]);
  assert.deepEqual(overviewOrder("ask-first"), ["goal", "ask", "verdict", "risk", "sections", "gaps"]);
  assert.deepEqual(overviewOrder("leads"), ["goal", "verdict", "ask", "sections"]);
  for (const [file, model] of models) {
    const now = fitOverview(model, 1040, 800, 0, "now");
    assert.deepEqual(fitOverview(model, 1040, 800, 0, "ask-first"), now, file);
    const leads = fitOverview(model, 1040, 800, 0, "leads");
    assert.deepEqual(leads.groups.map(({ section, lead }) => [section, lead]), model.overview.sections.map(({ section, lead }) => [section, lead]), file);
    assert.deepEqual(leads.groups.flatMap(({ blocks }) => blocks.map(({ block, mode }) => ({ block: block.id, as: mode }))),
      model.overview.sections.find(({ rank }) => rank === 1)?.show.slice(0, 1) ?? [], file);
    assert.deepEqual(leads.folded, []);
  }
});

test("reading ruler attaches hover only to full-depth prose and rows", () => {
  const all = models.find(([name]) => name === "all-kinds-v2.view.json")[1];
  for (const kind of ["prose", "stats", "compare"]) {
    const block = all.sections.flatMap((s) => s.blocks).find((b) => b.kind === kind);
    const hover = (opts) => children(renderBlock(block, { t, prefix: "test", width: 660, ...opts }))
      .filter((n) => n.styles.some(([style]) => style === "hover"));
    assert.equal(hover({ ruler: true }).length, block.rows?.length ?? 1, kind);
    assert.equal(hover({ ruler: false }).length, 0);
    assert.equal(hover({ ruler: true, overview: true }).length, 0);
  }
});

test("picked compare retains its headings, and projected rows use ADE wire indices", () => {
  const all = models.find(([name]) => name === "all-kinds-v2.view.json")[1];
  const source = all.sections.flatMap((s) => s.blocks);
  const raw = source.find((b) => b.kind === "compare");
  const compare = { ...raw, rows: [...raw.rows].reverse() };
  assert.equal(compareRows(compare, "pick")[0].index, 1);
  const nodes = draw(compare, "pick", 760);
  assert.deepEqual(nodes.map((n) => n.id).filter((id) => id?.startsWith(`test-block-${compare.id}-row`)), [`test-block-${compare.id}-row-1`]);
  for (const col of compare.cols) assert.ok(nodes.some((n) => n.children.includes(col.head.t)));
  const trace = source.find((b) => b.kind === "trace");
  assert.deepEqual(traceRows(trace, "bad").map((r) => r.index), [1]);
  assert.ok(draw(trace, "bad").some((n) => n.id === `test-block-${trace.id}-row-1`));
});

test("compare width changes layout, not full or picked row membership or pin IDs", () => {
  const all = models.find(([name]) => name === "all-kinds-v2.view.json")[1];
  const raw = all.sections.flatMap((s) => s.blocks).find((b) => b.kind === "compare");
  const compare = { ...raw, rows: [...raw.rows].reverse() };
  const ids = (nodes) => nodes.map((n) => n.id).filter((id) => id?.startsWith(`test-block-${compare.id}-row-`));
  for (const width of [299, 300]) {
    const full = draw(compare, undefined, width);
    assert.deepEqual(ids(full), [`test-block-${compare.id}-row-1`, `test-block-${compare.id}-row-0`], `full ${width}px`);
    for (const row of compare.rows) assert.ok(full.some((n) => n.children.includes(row.name.t)));
    assert.deepEqual(ids(draw(compare, "pick", width)), [`test-block-${compare.id}-row-1`], `overview ${width}px`);
    const face = children(renderBlock({ ...compare, rows: [compare.rows[1]] }, { t, width, mode: "pick", face: true }));
    assert.ok(face.some((n) => n.children.includes(compare.rows[1].name.t)));
    assert.ok(!face.some((n) => n.id || n.children.includes(compare.rows[0].name.t)));
  }
});

test("full-report gutters cover every typed wire row; projections never get comment handlers", () => {
  for (const [file, model] of models) for (const block of model.sections.flatMap((s) => s.blocks)) {
    for (const width of [276, 660]) {
      const anchors = [], decorated = [];
      const options = { t, width, rowGutter: 28, prefix: "full",
        decorateRow: (id, row, node) => { anchors.push([id, row]); return node; },
        decorateBlock: (block, node) => { decorated.push(block.id); return node; },
        onSelection() {}, pinHighlights: () => [{ start: 0, end: 1 }] };
      const full = children(renderBlock(block, options));
      const count = (block.opts ?? block.rows ?? []).length;
      assert.deepEqual(anchors.sort((a, b) => a[1] - b[1]), Array.from({ length: count }, (_, i) => [block.id, i]), `${file}: ${block.kind}`);
      assert.deepEqual(decorated, [block.id]);
      if (block.kind === "prose") assert.ok(full.some((n) => n.styles.some(([method]) => method === "on_selection_change")));
      anchors.length = 0;
      decorated.length = 0;
      const overview = children(renderBlock(block, { ...options, overview: true }));
      assert.deepEqual(anchors, []);
      assert.deepEqual(decorated, []);
      assert.ok(overview.every((n) => !n.styles.some(([method]) => method === "on_selection_change")));
    }
  }
});

test("the paired ADE faces draw at 160, 188 and 300 px without shrinking or interactive blocks", () => {
  const faces = readdirSync(dir).filter((file) => file.endsWith(".face.json"));
  // The CLI history fixture exercises detail/thread wire data, not card faces.
  assert.deepEqual(faces.sort(), files.filter((file) => file !== "history.view.json")
    .map((file) => file.replace(".view.json", ".face.json")).sort());
  for (const file of faces) {
    const face = JSON.parse(readFileSync(new URL(file, dir), "utf8"));
    // Exercise both the requested card widths and the same block widths after insets.
    for (const cardWidth of [160, 180, 188, 208, 300, 320]) {
      const node = renderFace({ face, title: "raw row title", cover: "unused.png" },
        { cardWidth, faceHeight: 196 }, t);
      const nodes = children(node), texts = nodes.flatMap((n) => n.children.filter((s) => typeof s === "string"));
      assert.ok(texts.includes(face.status_label) && texts.includes(face.title) && texts.includes(face.verdict), file);
      if (face.lead) assert.ok(texts.includes(face.lead), file);
      assert.ok(!texts.includes("raw row title"), file);
      const calls = nodes.flatMap((n) => n.styles);
      const sizes = calls.filter(([name]) => name === "text_size").map(([, size]) => size);
      assert.ok(sizes.length && Math.min(...sizes) === 11, file);
      assert.ok(nodes.every((n) => !n.id && n.type !== "image" && n.type !== "markdown"), file);
      assert.ok(!calls.some(([name]) => /^(on_|scale|tooltip|overflow_x_scrollbar)/.test(name)), file);
    }
  }
});

test("rows1 keeps a complete compact data row and allows a fourth verdict line", () => {
  const face = { face: 2, title: "제목", verdict: "결론", status_label: "설명", block: { id: "b", kind: "stats", title: null, ln: [1, 2], axis: null, rows: [
    { label: { t: "첫 측정" }, series: [{ v: "420ms" }, { v: "430ms" }], bars: null, note: null },
    { label: { t: "둘째 측정" }, series: [{ v: "99%" }], bars: null, note: null },
  ] } };
  const render = (variant) => children(renderFace({ face, status: "info" }, { cardWidth: 181, faceHeight: 196 }, t, variant));
  for (const [variant, limit] of [["rows2", 51], ["rows1", 68], [undefined, 68]]) {
    const nodes = render(variant);
    assert.ok(nodes.find((n) => n.children.includes(face.verdict)).styles.some(([style, value]) => style === "max_h" && value === limit));
    for (const text of ["첫 측정", "420ms", "430ms"]) assert.ok(nodes.some((n) => n.children.includes(text)), text);
    assert.equal(nodes.some((n) => n.children.includes("둘째 측정")), variant === "rows2");
  }
});

test("card stats keep units on one line and drop the baseline first when the series cannot fit", () => {
  const face = { face: 2, title: "결제 API", verdict: "복구", status_label: "완료", block: { id: "b", kind: "stats", title: null, ln: [1, 2],
    axis: ["평소", "사고 중", "롤백 뒤"], rows: [{ label: { t: "결제 p95" },
      series: [{ v: "180ms" }, { v: "1,240ms", m: "!" }, { v: "195ms" }], bars: [0.15, 1, 0.16], note: null }] } };
  for (const [variant, narrow] of [["rows2", 181], ["rows1", 118]]) {
    const render = (cardWidth) => children(renderFace({ face, status: "done" }, { cardWidth, faceHeight: 196 }, t, variant));
    const sample = (nodes, value) => nodes.find((n) => n.children.includes(value));
    const small = render(narrow);
    assert.equal(sample(small, "180ms"), undefined, variant);
    for (const value of ["1,240ms", "195ms"]) assert.ok(sample(small, value)?.styles.some(([name]) => name === "whitespace_nowrap"), `${variant}: ${value}`);
    if (variant === "rows2") {
      assert.equal(sample(small, "평소"), undefined);
      assert.deepEqual(small.filter((n) => n.children.includes("사고 중") || n.children.includes("롤백 뒤"))
        .map((n) => n.children[0]), ["사고 중", "롤백 뒤"]);
    }
    assert.ok(sample(render(260), "180ms"), variant);
    assert.ok(sample(render(62), "195ms")?.styles.some(([name]) => name === "truncate"), variant);
  }
});

test("face stats keep the longest fitting suffix with either packed or equal columns", () => {
  const all = ["1ms", "24ms", "가", "260ms", "1,240ms"].map((v) => ({ v }));
  for (const size of [11, 13]) for (let length = 0; length <= all.length; length++) {
    const series = all.slice(0, length);
    for (const packed of [false, true]) for (let width = 10; width <= 200; width += 5) {
      const gap = 4, slots = length + (packed ? 0 : 1);
      const expected = series.findIndex((_, i) => {
        const widths = series.slice(i).map(({ v }) => Math.ceil([...v].reduce((n, c) => n + (c === "가" ? size : size * 0.55), 0)) + 2);
        const need = packed ? widths.reduce((x, y) => x + y, 0) : (slots - i) * Math.max(...widths);
        return need + gap * (slots - i - 1) <= width;
      });
      assert.equal(faceStatsStart(series, width, { size, gap, slots, packed }), expected < 0 ? Math.max(0, length - 1) : expected);
    }
  }
});

test("bad trace overview only draws anomalies; face draws the CLI's projected fallback", () => {
  const all = models.find(([name]) => name === "all-kinds-v2.view.json")[1];
  const b = all.sections.flatMap((s) => s.blocks).find((block) => block.kind === "trace");
  const rows = Array.from({ length: 4 }, (_, i) => ({ ...b.rows[i % b.rows.length], text: { t: `step ${i}` }, bad: false }));
  const block = { ...b, rows, phases: [] };
  const ids = (nodes) => nodes.map((n) => n.id).filter((id) => id?.startsWith(`test-block-${b.id}-row-`));
  for (const width of [188, 760]) {
    assert.deepEqual(ids(draw(block, undefined, width)), rows.map((_, i) => `test-block-${b.id}-row-${i}`));
    assert.deepEqual(ids(draw(block, "bad", width)), [], `overview ${width}px`);
    const anomaly = { ...block, rows: rows.map((r, i) => ({ ...r, bad: i === 2 })) };
    assert.deepEqual(ids(draw(anomaly, "bad", width)), [`test-block-${b.id}-row-2`]);
  }
  const nodes = children(renderBlock({ ...block, rows: rows.slice(0, 2) }, { t, mode: "bad", face: true, width: 188 }));
  assert.ok(!nodes.some((n) => n.id || n.type === "path"));
  assert.ok(nodes.some((n) => n.children.includes(b.path.nodes[rows[0].node].name)));
  assert.deepEqual(nodes.flatMap((n) => n.children.filter((s) => typeof s === "string" && /^step \d$/.test(s))), ["step 0", "step 1"]);
});

test("the states band marks every odd item with !", () => {
  for (const [file, model] of models) {
    for (const states of model.sections.flatMap((s) => s.blocks).filter((b) => b.kind === "states")) {
      assert.equal(draw(states, "band").filter((n) => n.children.includes("!")).length,
        states.band.groups.flatMap((g) => g.items).filter((i) => i.odd).length, file);
    }
  }
});

test("face v2 draws every states group in wire order; only the full band includes unknown totals", () => {
  const face = JSON.parse(readFileSync(new URL("B-ade2.face.json", dir), "utf8"));
  const model = models.find(([name]) => name === "B-ade2.view.json")[1];
  const states = model.sections.flatMap((s) => s.blocks).find((b) => b.kind === "states");
  const render = (face) => children(renderFace({ face, title: "목록 제목" }, { cardWidth: 181, faceHeight: 196 }, t));
  const nodes = render(face);
  const groups = ["일부 미확인 3", "전부 확인됨 3"];
  const row = nodes.find((n) => n.children[0]?.recording?.children.includes(groups[0]));
  assert.deepEqual(row?.children.map((node) => node.recording.children[0]), groups);
  for (const node of row.children) assert.ok(node.recording.styles.some(([name]) => name === "flex_none"));
  assert.ok(!nodes.some((n) => n.children.includes("남은 확인 4")));
  const captions = (nodes) => nodes.flatMap((n) => n.children.filter((c) =>
    ["일부 미확인", "전부 확인됨", "3", "남은 확인 4", "남은 확인 0"].includes(c)));
  const expected = ["일부 미확인", "3", "남은 확인 4", "전부 확인됨", "3"];
  for (const mode of ["band", undefined]) assert.deepEqual(captions(draw(states, mode)), expected);
  const zero = { ...states, band: { ...states.band, groups: states.band.groups.map((g) =>
    g.unknown == null ? g : { ...g, unknown: 0 }) } };
  assert.deepEqual(captions(draw(zero, "band")), ["일부 미확인", "3", "남은 확인 0", "전부 확인됨", "3"]);
  assert.ok(!render({ ...face, face: 1 }).some((n) => n.children.includes(face.verdict)));
});

test("each incomplete to-do row shows one 미정, even in compact mode", () => {
  const due = { t: "12/12" }, owner = { t: "팀" }, what = { t: "검증" };
  const todo = { id: "test-todo", kind: "todo", open: 4, rows: [
    { what, due }, { what, owner }, { what }, { what, owner: { t: "" }, due: { t: "" } }, { what, owner, due },
  ] };
  for (const mode of [undefined, "compact"]) {
    assert.equal(draw(todo, mode).filter((n) => n.children.includes("미정")).length, 4);
  }
});

test("section navigation uses measured scroll position; numbers address findings only", () => {
  const sections = [{ y: 200, level: 2 }, { y: 425, level: 2 }, { y: 700, level: 3 }];
  assert.equal(sectionTarget(sections, 0, "alt-down"), 200);
  assert.equal(sectionTarget(sections, 310, "alt-down"), 425);
  assert.equal(sectionTarget(sections, 310, "alt-up"), 200);
  assert.equal(sectionTarget(sections, 425, "alt-up"), 200);
  assert.equal(sectionTarget(sections, 701, "alt-down"), null);
  assert.equal(sectionTarget(sections, 701, "2"), 425);
  assert.equal(sectionTarget(sections, 701, "3"), null);
  assert.equal(sectionTarget(sections, 120, "alt-up"), 0);
  assert.equal(sectionTarget(sections, 425, "0"), 0);
});

test("tocBadges prioritizes pending actions/warnings over passive content hints", () => {
  assert.deepEqual(tocBadges({ blocks: [{ id: "d1", kind: "decision" }, { id: "t1", kind: "table", verified: 3 }] }),
    [{ text: "결정 필요 1", tone: "accent" }]);
  assert.deepEqual(tocBadges({ blocks: [{ id: "d1", kind: "decision" }] }, { decisionState: () => "done" }),
    [{ text: "선택 완료", tone: "ok" }]);
  assert.deepEqual(tocBadges({ blocks: [{ id: "f1", kind: "form" }] }, { formSubmitted: false }),
    [{ text: "응답 필요", tone: "accent" }]);
  assert.deepEqual(tocBadges({ blocks: [{ id: "f1", kind: "form" }] }, { formSubmitted: true }),
    [{ text: "제출 완료", tone: "ok" }]);
  assert.deepEqual(tocBadges({ blocks: [{ id: "s1", kind: "states", band: { groups: [{ tone: "wn", count: 2 }, { tone: "gd", count: 3 }] } }] }),
    [{ text: "미확인 2", tone: "warn" }]);
  assert.deepEqual(tocBadges({ blocks: [{ id: "st", kind: "stats" }, { id: "tb", kind: "table", verified: 2 }, { id: "im", kind: "image" }] }),
    [{ text: "지표 · 수식표", tone: "muted" }]);
});

test("viewer addresses one report by exact ID and never loads a non-cache asset path", () => {
  assert.deepEqual(viewArgs("/store", "/cache", "--json"), ["--store", "/store", "view", "--cache", "/cache", "--json", "--", "--json"]);
  assert.equal(mediaPath("123f.webp"), "data/hj-artifacts/cache/123f.webp");
  for (const src of [null, "a.png/../b.png", "../other.png", "/tmp/aa.svg", "AA.svg", "http://a.svg"]) assert.equal(mediaPath(src), null);
});

async function viewerHarness({ markSeen = false } = {}) {
  const source = new URL("./viewer.js", viewSource);
  const proc = data(`export const calls = [], reads = []; export const exec = (bin, args) =>
    new Promise((resolve) => calls.push({ bin, args, resolve }));
  export const readTextFile = (path) => new Promise((resolve) => reads.push({ path, resolve }));`);
  const scroller = data(`export class Scroller { setTop(top) { this.top = top; } measure() {} view(_t, render) { return render(); } }
    export const unzoom = (n) => n;`);
  const imports = { herdr: proc, "gpui-kit": host, "gpui-base": host, "./scroller.js": scroller, "./blocks.js": blocksModule,
    "./comments.js": data(`export class Comments {
      release() {} update() {} beginReportRead() { return () => {}; } syncRecipient() {} limitCursor() {}
      key() { return false; }
      decorate(_t, _block, _row, node) { return node; } highlights() { return []; }
    } export const GUTTER=28, SHEET_BREAK=760, SIDEBAR=340;`) };
  const { Viewer } = await import(data(readFileSync(source, "utf8").replace(/from "([^"]+)"/g, (_m, name) =>
    `from "${imports[name] ?? new URL(name, source).href}"`)));
  const { calls, reads } = await import(proc);
  const callStart = calls.length, readStart = reads.length;
  const tasks = [], timers = [];
  const cx = {
    spawn: (fn) => tasks.push(fn(cx)),
    new(Class) {
      const view = new Class();
      let node = view.render();
      let released = false;
      return {
        draw() { assert.equal(released, false); node = view.render(); },
        get recording() {
          if (released) throw new Error("this Entity has been released and can no longer be mounted");
          return node.recording;
        },
        release() { released = true; },
      };
    },
    notify(entity) { entity?.draw(); },
    timer: { after(_ms, fn) { timers.push(fn); } },
  };
  const location = { cli: "/test/ade", store: "/test/store" };
  const viewer = new Viewer({ id: "demo" }, { width: 1000, height: 800 }, { location });
  if (!markSeen && viewer.markSeen) viewer.markSeen = () => {};
  const flushTimers = () => { for (const timer of timers.splice(0)) timer(cx); };
  return { viewer, cx, location, tasks, flushTimers, calls: () => calls.slice(callStart), reads: () => reads.slice(readStart) };
}

const videoFixture = JSON.parse(readFileSync(new URL("video-item.json", dir), "utf8"));
const videoFile = `${"a".repeat(64)}.mp4`;
const videoPoster = `${"b".repeat(64)}.png`;
const videoPreview = `${"c".repeat(64)}.webp`;
for (const [state, preview, poster, file, duration, source] of [
  ["preview", videoPreview, videoPoster, videoFile, 67045, videoPreview],
  ["poster only", null, videoPoster, videoFile, 4000, videoPoster],
  ["placeholder", null, null, videoFile, null, null],
  ["preview without original", videoPreview, null, null, 3000, videoPreview],
]) test(`video: ${state} stays a pinnable image block and never animates in overview or card`, async () => {
  const { viewer, cx, location, tasks, calls } = await viewerHarness();
  const block = { ...videoFixture, id: "clip", src: poster, video: { file, poster, preview, duration_ms: duration } };
  const model = structuredClone(models[0][1]);
  model.id = viewer.row.id;
  model.sections = [{ id: "body", title: { t: "영상" }, level: 2, blocks: [block] }];
  model.overview = { todo: null, sections: [{ section: "body", rank: 1, lead: null, folded: [], show: [{ block: "clip", as: "full" }] }] };
  viewer.load(location, "/home", cx);
  calls()[0].resolve({ code: 0, stdout: JSON.stringify(model) });
  await tasks[0];
  assert.equal(viewer.error, null);
  assert.equal(viewer.data.missing, source ? 0 : 1);

  const pinned = [];
  viewer.comments.decorate = (_t, id, row, node) => { pinned.push([id, row]); return node; };
  const full = children(viewer.fullSection(model.sections[0], 348, t, 0, {}));
  assert.deepEqual(pinned, [["clip", null]]);
  const pictures = full.filter(({ type }) => type === "image");
  assert.deepEqual(pictures.map(({ source }) => source), source ? [mediaPath(source)] : []);
  if (source) {
    assert.ok(pictures[0].styles.some(([name, value]) => name === "w" && value === 320));
    assert.ok(pictures[0].styles.some(([name, value]) => name === "h" && value === 320 * block.h / block.w));
  } else {
    assert.ok(full.some((n) => n.children.includes("미리보기 없음")));
    assert.ok(full.some((n) => n.children.includes(videoFile)));
  }
  const badge = { preview: "1:07", "poster only": "0:04", "preview without original": "0:03" }[state];
  if (badge) assert.ok(full.some((n) => n.children.includes(badge)));
  const button = full.find((n) => n.id?.endsWith("-clip-video-open"));
  assert.equal(Boolean(button), Boolean(file));
  if (button) {
    assert.ok(full.some((n) => n.children.includes("▶")));
    const click = button.styles.find(([name]) => name === "on_click")[1];
    const clickCx = { ...cx, stop_propagation() {} };
    click({}, clickCx);
    assert.deepEqual(calls().slice(1).map(({ bin, args }) => ({ bin, args })), [{
      bin: location.cli, args: ["--store", location.store, "open", "--asset", videoFile, "--", model.id],
    }]);
    if (state === "poster only") {
      calls()[1].resolve({ code: 1 });
      await tasks[1];
      assert.equal(viewer.videoError, true);
      click({}, clickCx);
    }
    calls().at(-1).resolve({ code: 0 });
    await tasks.at(-1);
    assert.equal(viewer.videoError, false);
  } else assert.equal(calls().length, 1);

  const overview = draw(block, "full");
  assert.ok(overview.every((n) => n.source !== mediaPath(videoPreview) && n.type !== "button"));
  const face = { face: 2, title: "제목", verdict: "결론", status_label: "완료", block };
  assert.ok(children(renderFace({ face }, { cardWidth: 181, faceHeight: 196 }, t))
    .every((n) => n.type !== "image" && n.type !== "button"));
});

test("an empty ask is explicit in its normal position in all overview compositions, but not on cards", async () => {
  const { viewer, cx } = await viewerHarness();
  const model = {
    head: { title: { t: "제목" }, verdict: { t: "결론" }, ask: null, gaps: [] }, overview: { sections: [] }, sections: [],
  };
  viewer.data = { model };
  const render = () => children(viewer.view(t, () => {}, new Map(), null, cx));
  for (const variant of ["now", "ask-first", "leads"]) {
    viewer.setReading("scroll", variant, false);
    const texts = render().flatMap(({ children, source }) =>
      [...children, source].filter((child) => ["결론", "할 일 없음"].includes(child)));
    assert.deepEqual(texts, variant === "ask-first" ? ["할 일 없음", "결론"] : ["결론", "할 일 없음"], variant);
  }
  model.head.ask = { t: "승인" };
  const asked = render();
  assert.ok(asked.some((n) => n.children.includes("승인") || n.source === "승인"));
  assert.ok(!asked.some((n) => n.children.includes("할 일 없음")));
  const face = { face: 2, title: "제목", verdict: "결론", ask: null };
  assert.ok(!children(renderFace({ face }, { cardWidth: 181, faceHeight: 196 }, t))
    .some((n) => n.children.includes("할 일 없음")));
});

test("the scroll viewer puts a labelled divider between the overview and body and includes it in jump offsets", async () => {
  const { viewer, cx } = await viewerHarness();
  viewer.data = { model: {
    head: { title: { t: "제목" }, verdict: { t: "결론" }, ask: null, gaps: [] }, overview: { sections: [] },
    sections: ["a", "b"].map((id) => ({ id, title: { t: id }, level: 2, blocks: [] })),
  } };
  const render = () => children(viewer.view(t, () => {}, new Map(), null, cx));
  viewer.setReading("scroll", "now", false);
  const nodes = render();
  const ids = ["artifact-overview", "artifact-body-divider", "artifact-body-a", "artifact-body-b"];
  assert.deepEqual(nodes.map(({ id }) => id).filter((id) => ids.includes(id)), ids);
  const divider = nodes.find(({ id }) => id === "artifact-body-divider");
  assert.ok(divider.children.flatMap(children).some((n) => n.children.includes("본문")));
  viewer.heights.set("artifact-overview", 420);
  viewer.jump("a", cx);
  assert.equal(viewer.scroll.top, 420 + divider.styles.find(([name]) => name === "h")[1]);
  viewer.setReading("step", "now", false);
  assert.ok(!render().some(({ id }) => id === "artifact-body-divider"));
});

test("step renders an overview and two distinct sections with a position marker", async () => {
  const { viewer, cx } = await viewerHarness();
  viewer.data = { model: {
    head: { title: { t: "제목" }, verdict: { t: "결론" }, gaps: [] }, overview: { sections: [] },
    sections: ["a", "b"].map((id) => ({ id, title: { t: `절 ${id}` }, level: 2,
      blocks: [{ id: `block-${id}`, kind: "prose", md: `본문 ${id}` }] })),
  } };
  viewer.setReading("step", "now", false);
  for (const [index, id, text] of [[0, "artifact-overview", "0 / 2 · 개요"],
    [1, "artifact-body-a", "1 / 2"], [2, "artifact-body-b", "2 / 2"]]) {
    if (index > 0) assert.equal(viewer.move("space", cx), true);
    const nodes = children(viewer.view(t, () => {}, new Map(), null, cx));
    assert.deepEqual(nodes.map((node) => node.id).filter((id) =>
      ["artifact-overview", "artifact-body-a", "artifact-body-b"].includes(id)), [id]);
    const marker = nodes.find((node) => node.id === "artifact-step-marker");
    assert.ok(marker);
    assert.ok(marker.children.some((child) => child.recording?.children.includes(text)));
    if (index > 0) assert.ok(nodes.some(({ source }) => source === `본문 ${id.at(-1)}`));
  }
});

test("canonical version refresh is independent of the grid and does not reload an unchanged report", async () => {
  const { viewer, cx, location, tasks, calls, reads } = await viewerHarness();
  const home = "/test/app", meta = `${location.store}/a/demo/meta.json`;
  const report = (index, version) => calls()[index].resolve({ code: 0, stdout: JSON.stringify({ ...models[0][1], id: "demo", version }) });
  const check = (index, version) => reads()[index].resolve(JSON.stringify({ version }));
  viewer.load(location, home, cx);
  viewer.syncVersion(location, home, cx); // First show while the open request is still running.
  assert.equal(calls().length, 1);
  assert.equal(reads().length, 0);
  report(0, 1);
  await tasks[0];
  assert.equal(reads()[0].path, meta);
  check(0, 1);
  await tasks[1];
  assert.equal(calls().length, 1);

  viewer.scroll.setTop(340);
  viewer.syncVersion(location, home, cx); // A store event for a different report.
  check(1, 1);
  await tasks[2];
  assert.equal(calls().length, 1);
  assert.equal(viewer.scroll.top, 340);

  viewer.syncVersion(location, home, cx);
  check(2, 2);
  await tasks[3];
  assert.equal(calls().length, 2);
  viewer.syncVersion(location, home, cx); // A second publish arrives during view v2.
  report(1, 2);
  await tasks[4];
  check(3, 3);
  await tasks[5];
  report(2, 3);
  await tasks[6];
  assert.equal(viewer.model.version, 3);
  assert.equal(viewer.scroll.top, 0);

  viewer.syncVersion(location, home, cx); // Return to the tab after a hidden publish.
  check(4, 4);
  await tasks[7];
  report(3, 4);
  await tasks[8];
  assert.equal(viewer.model.version, 4);

  viewer.syncVersion(location, home, cx);
  viewer.release();
  check(5, 5);
  await tasks[9];
  assert.equal(calls().length, 4);
});

test("a stale view result cannot replace the current report; unknown schema shows only the Korean ade update notice", async () => {
  const { viewer, cx, location, tasks, calls: getCalls } = await viewerHarness();
  viewer.load(location, "/test/app", cx);
  viewer.load(location, "/test/app", cx);
  const calls = getCalls();
  assert.equal(calls.length, 2);
  assert.equal(calls[1].bin, location.cli);
  assert.deepEqual(calls[1].args, viewArgs(location.store, "/test/app/data/hj-artifacts/cache", "demo"));
  calls[1].resolve({ code: 0, stdout: '{"schema":2}' });
  await tasks[1];
  calls[0].resolve({ code: 0, stdout: JSON.stringify(models[0][1]) });
  await tasks[0];
  assert.equal(viewer.model, undefined);
  assert.deepEqual(viewer.view(t).recording.children, ["ade를 업데이트하세요"]);
});

test("M3: partial schema 1 never reaches the viewer and offers a retry; cards keep title and verdict without a face", async () => {
  const { viewer, cx, location, tasks, calls } = await viewerHarness();
  viewer.load(location, "/test/app", cx);
  calls()[0].resolve({ code: 0, stdout: '{"schema":1,"version":1,"sections":[]}' });
  await tasks[0];
  assert.equal(viewer.model, undefined);
  assert.ok(children(viewer.view(t, () => {}, new Map(), null, cx)).some(({ id }) => id === "artifact-view-retry"));
  for (const face of [undefined, { face: 1 }, { face: 2, title: "T", verdict: "V", block: { kind: "stats" } }]) {
    const card = renderFace({ title: "승인", verdict: "배포 가능", face }, { cardWidth: 181, faceHeight: 196 }, t);
    assert.ok(children(card).some((n) => n.children.includes("배포 가능")));
  }
});

test("M4: mark the version actually displayed as seen; a card uses the server's unseen bit", async () => {
  const v = await viewerHarness({ markSeen: true });
  v.viewer.load(v.location, "/test/app", v.cx);
  v.calls()[0].resolve({ code: 0, stdout: JSON.stringify({ ...models[0][1], id: "demo", version: 3 }) });
  await v.tasks[0];
  const seen = v.calls().find(({ args }) => args[2] === "seen");
  assert.deepEqual(seen?.args, ["--store", v.location.store, "seen", "--version", "3", "--", "demo"]);
  seen.resolve({ code: 0, stdout: "" });
  const metrics = { cardWidth: 181, faceHeight: 196 };
  const dot = (unseen) => children(renderFace({ title: "T", unseen }, metrics, t))
    .some((n) => n.styles.some(([key, size]) => key === "size" && size === 6));
  assert.equal(dot(true), true);
  assert.equal(dot(false), false);
});

test("M8: 300 Markdown blocks are built at start, not on a scroll within the same section", async () => {
  const { viewer, cx, flushTimers } = await viewerHarness();
  const builds = [];
  viewer.data = { model: { head: { title: { t: "T" }, verdict: { t: "V" }, gaps: [] },
    overview: { sections: [] }, sections: [
      { id: "a", blocks: Array.from({ length: 300 }, (_, i) => ({ id: "b" + i, kind: "prose", md: "word" })) },
    ] } };
  const original = viewer.fullSection.bind(viewer);
  viewer.fullSection = (...args) => { builds.push(args[0].blocks.length); return original(...args); };
  viewer.setReading("scroll", "now", false);
  viewer.attach(cx, cx.new(class { render() { return viewer.renderDocument(); } }));
  viewer.heights.set("artifact-overview", 100);
  viewer.heights.set("a", 9000);
  viewer.scrollRestore = null; // Measure a steady-state scroll after the initial reset.
  viewer.scroll.top = 700;
  viewer.view(t, () => {}, new Map(), null, cx);
  flushTimers();
  viewer.scroll.top = 740;
  viewer.view(t, () => {}, new Map(), null, cx);
  flushTimers();
  assert.deepEqual(builds, [300]);
  viewer.scroll.top = 50;
  viewer.view(t, () => {}, new Map(), null, cx);
  flushTimers();
  assert.deepEqual(builds, [300, 300], "crossing a section invalidates retained content");
  viewer.release();
});

test("replacing a report must not release the tab's retained document while an older snapshot still refers to it", async () => {
  const { viewer, cx, flushTimers } = await viewerHarness();
  viewer.data = { model: models[0][1] };
  const tabDocument = cx.new(class { render() { return viewer.renderDocument?.() ?? element("div"); } });
  viewer.attach(cx, tabDocument);
  const saved = viewer.view(t, () => {}, new Map(), null, cx);
  flushTimers();
  assert.ok(children(saved).some(({ id }) => id === "artifact-overview"));
  viewer.release();
  flushTimers(); // Retiring the report must also make any queued document notification harmless.
  assert.doesNotThrow(() => children(saved), "a suspended parent can still hold its last successful snapshot");
  assert.ok(children(saved).some(({ children }) => children.includes(tabDocument)),
    "the document belongs to the tab, not to one report");
});

test("an open pin is marked in the margin and its thread card stays beside the text it belongs to", async () => {
  const base = new URL("../../herdr/hj-artifacts/", import.meta.url);
  const ui = data(`export * from "${host}"; export const Textarea = null, TextareaState = null, Popup = null;`);
  const { Comments } = await import(data(readFileSync(new URL("comments.js", base), "utf8")
    .replace(/from "gpui-(kit|base)"/g, `from "${ui}"`)
    .replace('from "herdr"', `from "${data("export const exec = null, terminals = () => [];")}"`)
    .replace('from "./agent-delivery.js"', `from "${new URL("../lib/agent-delivery.js", base).href}"`)
    .replace('from "./scroller.js"', `from "${data("export const unzoom = n => n;")}"`)
    .replace('from "./blocks.js"', `from "${blocksModule}"`)
    .replace('from "./comment-delivery.js"', `from "${data("export const canRetryDelivery = () => false, deliveryRecoveryAt = () => null, needsDeliveryStatus = () => false;")}"`)
    .replace('from "./history-model.js"', `from "${new URL("history-model.js", base).href}"`)
    .replace('from "./comments-model.js"', `from "${new URL("comments-model.js", base).href}"`)));
  const pin = { id: "c1", number: 1, body: "근거를 추가해 주세요.", resolved: false, replies: [] };
  const comments = Object.assign(Object.create(Comments.prototype), {
    model: { version: 1 }, projection: { at: new Map() }, draftEntries: new Set(), expanded: new Set(["c1"]),
    deliveryItems: {}, currentPin: null, anchor: (block, row) => ({ block, row }),
  });
  const styles = (node, name) => node.recording.styles.filter(([key]) => key === name);
  const content = element("div");
  const parts = (node) => node.recording.children;

  const plain = comments.decorate(t, "b-1", null, content);
  assert.deepEqual(styles(parts(plain)[0], "border_color"), [["border_color", "#00000000"]], "the margin keeps its width when no pin is open");

  const { anchorSlot } = await import(new URL("comments-model.js", base).href);
  comments.projection.at.set(anchorSlot({ block: "b-1", row: null }), [pin]);
  comments.currentPin = "c1";
  const open = comments.decorate(t, "b-1", null, content);
  const [rail, body] = parts(open);
  assert.ok(styles(open, "items_stretch").length, "the margin spans the whole block");
  assert.deepEqual(styles(rail, "border_color"), [["border_color", t.accent]]);
  assert.equal(styles(body, "border_l_2").length, 0, "the block does not move or lose width when its pin opens");
  assert.equal(parts(body)[0], content);

  const inline = parts(body)[1];
  assert.deepEqual(styles(inline, "max_w"), [["max_w", 640]]);
  assert.equal(styles(inline, "border_l_2").length, 0, "one accent bar per open pin");
  assert.deepEqual(styles(inline, "border_color"), [["border_color", t.border]], "the card does not compete with the accent in the margin");
  assert.equal(styles(parts(inline).at(-1), "justify_end").length, 0, "the actions sit under the comment, not at the far edge");

  comments.currentPin = "another";
  assert.deepEqual(styles(parts(comments.decorate(t, "b-1", null, element("div")))[0], "border_color"), [["border_color", t.accent]],
    "an expanded pin stays marked when another pin gets focus");
  comments.expand("c1", { notify() {} });
  const closed = comments.decorate(t, "b-1", null, element("div"));
  assert.deepEqual(styles(parts(closed)[0], "border_color"), [["border_color", "#00000000"]],
    "collapsing the selected pin clears the accent without changing the margin");
  assert.ok(!children(closed).some(({ id }) => id === "comment-inline-c1"));
  const side = comments.threadView(pin, t, "side", { sidebar: true });
  assert.equal(styles(side, "border_l_2").length, 1);
  assert.equal(styles(parts(side).at(-1), "justify_end").length, 1);
  // Embedded inside an already-bordered History card (`header: false`) must not double up a second left bar.
  const embedded = comments.threadView(pin, t, "side", { sidebar: true, header: false });
  assert.equal(styles(embedded, "border_l_2").length, 0);
  assert.equal(styles(embedded, "border_t_1").length, 1);
});
