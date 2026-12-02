import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";

const source = await readFile(new URL("../../herdr/lib/flow-layout.js", import.meta.url));
const {
  FLOW_DEFAULTS, centerOn, clampPan, estimateTextWidth, fitView, flowGeometryKey, layoutFlow, neighborsOf, placeLabel, zoomAt,
} = await import(`data:text/javascript;base64,${source.toString("base64")}`);

const overlaps = (a, b) => a.x < b.x + b.w && a.x + a.w > b.x && a.y < b.y + b.h && a.y + a.h > b.y;
const contains = (outer, inner) => inner.x >= outer.x && inner.y >= outer.y
  && inner.x + inner.w <= outer.x + outer.w && inner.y + inner.h <= outer.y + outer.h;
const center = r => ({ x: r.x + r.w / 2, y: r.y + r.h / 2 });

// A PO pill on the left and two framed runs, one with a reviewer band and a folded wide column.
function liveGraph() {
  const nodes = [{ id: "po", w: 132, h: 52 }];
  const edges = [];
  const groups = [{ id: "run:a", label: "WEB · #A" }, { id: "run:b", label: "API · #B" }];
  nodes.push({ id: "a/arch", group: "run:a", w: 216, h: 84 });
  for (let i = 1; i <= 6; i++) {
    nodes.push({ id: `a/b${i}`, group: "run:a", w: 216, h: 84 });
    edges.push({ id: `take${i}`, from: "a/arch", to: `a/b${i}` });
  }
  nodes.push({ id: "a/critic", group: "run:a", w: 216, h: 84, band: 1, alignTo: ["a/arch", "a/b1"] });
  edges.push({ id: "rev1", from: "a/arch", to: "a/critic" }, { id: "rev2", from: "a/b1", to: "a/critic" });
  for (const id of ["b/dev", "b/qa"]) nodes.push({ id, group: "run:b", w: 216, h: 84 });
  edges.push({ id: "stem-a", from: "po", to: "run:a", rank: false }, { id: "stem-b", from: "po", to: "run:b", rank: false });
  edges.push({ id: "live", from: "po", to: "a/b2", rank: false, label: "S3" });
  return { nodes, edges, groups };
}

test("layoutFlow is deterministic and keeps every node rect and region frame apart", () => {
  const first = layoutFlow(liveGraph());
  const second = layoutFlow(liveGraph());
  assert.equal(JSON.stringify(first), JSON.stringify(second));
  assert.deepEqual(first.dropped, []);
  for (let i = 0; i < first.nodes.length; i++) {
    for (let j = i + 1; j < first.nodes.length; j++) {
      assert.equal(overlaps(first.nodes[i], first.nodes[j]), false, `${first.nodes[i].id} overlaps ${first.nodes[j].id}`);
    }
  }
  const [ga, gb] = first.groups;
  assert.equal(overlaps(ga, gb), false);
  assert.ok(gb.y >= ga.y + ga.h + FLOW_DEFAULTS.groupGap - 1, "explicit groups stack in input order");
  for (const n of first.nodes.filter(n => n.group)) assert.ok(contains(first.group(n.group), n), `${n.id} sits inside its region`);
  const po = first.node("po");
  assert.ok(po.x + po.w <= ga.x, "the implicit group sits in a column left of the regions");
  // Six siblings in one rank column fold into sub-columns of at most four.
  const siblings = first.nodes.filter(n => /^a\/b\d$/.test(n.id));
  assert.equal(new Set(siblings.map(n => n.col)).size, 1);
  assert.equal(new Set(siblings.map(n => n.x)).size, 2);
  assert.ok(first.width > 0 && first.height > 0);
});

test("layoutFlow terminates on cycles, drops bad input, and ranks longest paths", () => {
  const layout = layoutFlow({
    nodes: [{ id: "a" }, { id: "b" }, { id: "c" }, { id: "a" }, { id: "" }, { id: "d", rank: 3 }],
    edges: [
      { id: "ab", from: "a", to: "b" }, { id: "bc", from: "b", to: "c" }, { id: "ca", from: "c", to: "a" },
      { id: "ghost", from: "a", to: "nowhere" }, { id: "self", from: "a", to: "a" }, { id: "ab", from: "b", to: "a" },
    ],
  });
  assert.deepEqual(layout.nodes.map(n => n.id), ["a", "b", "c", "d"]);
  assert.deepEqual(layout.dropped, ["node:a", "node:", "edge:ghost", "edge:self", "edge:ab"]);
  assert.equal(layout.edges.length, 3);
  const cols = Object.fromEntries(layout.nodes.map(n => [n.id, n.col]));
  assert.equal(new Set([cols.a, cols.b, cols.c]).size, 3, "the cycle still spreads over three columns");
  assert.equal(cols.d, 3, "rank is a lower bound for the column");
  const chain = layoutFlow({ nodes: ["p", "q", "r"].map(id => ({ id })), edges: [{ id: "1", from: "p", to: "q" }, { id: "2", from: "q", to: "r" }, { id: "3", from: "p", to: "r" }] });
  assert.deepEqual(chain.nodes.map(n => n.col), [0, 1, 2]);
  assert.ok(chain.node("p").x < chain.node("q").x && chain.node("q").x < chain.node("r").x);
});

test("band rows sit below band 0, centered under their alignTo targets", () => {
  const layout = layoutFlow({
    nodes: [{ id: "a" }, { id: "b" }, { id: "rev", band: 1, alignTo: ["a", "b"] }, { id: "solo", band: 2 }],
    edges: [{ id: "ab", from: "a", to: "b" }, { id: "ar", from: "a", to: "rev" }, { id: "br", from: "b", to: "rev" }],
  });
  const a = layout.node("a"), b = layout.node("b"), rev = layout.node("rev"), solo = layout.node("solo");
  assert.ok(rev.y >= a.y + a.h + FLOW_DEFAULTS.bandGap);
  assert.ok(Math.abs(center(rev).x - (center(a).x + center(b).x) / 2) <= 1);
  assert.ok(solo.y >= rev.y + rev.h + FLOW_DEFAULTS.bandGap);
  // Different bands route vertically: bottom of the source to the top of the target.
  const ar = layout.edge("ar");
  assert.equal(ar.route, "v");
  assert.equal(ar.y1, a.y + a.h);
  assert.equal(ar.y2, rev.y);
  // Two edges into one side get distinct ports, ordered by where their other end is.
  const br = layout.edge("br");
  assert.ok(ar.x2 < br.x2);
  assert.equal(br.x2 - ar.x2, FLOW_DEFAULTS.portGap);
});

test("signature ignores data and labels but follows geometry; the memo key does too", () => {
  const base = liveGraph();
  const relabeled = liveGraph();
  relabeled.nodes[1].data = { status: "working", activity: "something new" };
  relabeled.edges.at(-1).label = "S3 r2 · 검토 중";
  relabeled.edges.at(-1).data = { emphasis: "live" };
  relabeled.groups[0].label = "WEB · #A · INFERRED";
  assert.equal(layoutFlow(base).signature, layoutFlow(relabeled).signature);
  assert.equal(flowGeometryKey(base), flowGeometryKey(relabeled));
  const grown = liveGraph();
  grown.nodes.push({ id: "b/extra", group: "run:b", w: 216, h: 84 });
  assert.notEqual(layoutFlow(base).signature, layoutFlow(grown).signature);
  assert.notEqual(flowGeometryKey(base), flowGeometryKey(grown));
  assert.notEqual(flowGeometryKey(base), flowGeometryKey(base, { nodeW: 200 }));
});

test("zoomAt keeps the world point under the cursor; fitView and centerOn stay in the viewport", () => {
  const layout = layoutFlow(liveGraph());
  const view = { zoom: 0.8, panX: 40, panY: -25 };
  const px = 310, py = 170;
  const before = { x: (px + view.panX) / view.zoom, y: (py + view.panY) / view.zoom };
  for (const next of [0.5, 1, 1.5]) {
    const after = zoomAt(view, next, px, py);
    assert.ok(Math.abs((px + after.panX) / after.zoom - before.x) < 1e-9);
    assert.ok(Math.abs((py + after.panY) / after.zoom - before.y) < 1e-9);
  }
  const vw = 960, vh = 900;
  const fit = fitView(layout, vw, vh);
  assert.ok(fit.zoom >= 0.5 && fit.zoom <= 1);
  assert.equal(Math.round(fit.zoom * 20), fit.zoom * 20, "zoom lands on a .05 step");
  const left = -fit.panX, top = -fit.panY;
  assert.ok(left >= 0 && top >= 0, "content starts inside the viewport");
  assert.ok(left + layout.width * fit.zoom <= vw + 1 && top + layout.height * fit.zoom <= vh + 1, "content ends inside it");
  const small = layoutFlow({ nodes: [{ id: "x" }] });
  assert.equal(fitView(small, 960, 640).zoom, 1, "a small graph is never enlarged");
  const c = centerOn(layout, "a/critic", vw, vh, 1);
  const critic = layout.node("a/critic");
  assert.ok(Math.abs(critic.x + critic.w / 2 - c.panX - vw / 2) <= 1);
  assert.equal(centerOn(layout, "missing", vw, vh, 1), null);
  const clamped = clampPan(layout, { zoom: 1, panX: 99999, panY: -99999 }, vw, vh);
  assert.ok(layout.width - clamped.panX >= 80 - 1e-9 && vh + clamped.panY >= 80 - 1e-9);
});

test("neighborsOf, label placement and text width estimates", () => {
  const layout = layoutFlow(liveGraph());
  const near = neighborsOf(layout, "a/critic");
  assert.deepEqual([...near.edges].sort(), ["rev1", "rev2"]);
  assert.deepEqual([...near.nodes].sort(), ["a/arch", "a/b1", "a/critic"]);
  assert.equal(neighborsOf(layout, null).nodes.size, 0);
  const live = layout.edge("live");
  assert.equal(live.label.text, "S3");
  const pill = placeLabel(layout, live, "S1 ✓ → S3 +1");
  assert.ok(pill.w > estimateTextWidth("S1 ✓ → S3 +1", 10));
  assert.equal(estimateTextWidth("ab", 10), 11.6);
  assert.equal(estimateTextWidth("검토", 10), 20);
});

test("a 24-node layout averages under 1 ms", () => {
  const nodes = [{ id: "po", w: 132, h: 52 }], edges = [], groups = [];
  for (let g = 0; g < 3; g++) {
    groups.push({ id: `g${g}` });
    edges.push({ id: `stem${g}`, from: "po", to: `g${g}`, rank: false });
    for (let i = 0; i < 7; i++) {
      nodes.push({ id: `g${g}/n${i}`, group: `g${g}`, band: i === 6 ? 1 : 0, alignTo: i === 6 ? [`g${g}/n0`, `g${g}/n1`] : undefined });
      if (i > 0 && i < 6) edges.push({ id: `g${g}/e${i}`, from: `g${g}/n${Math.floor((i - 1) / 2)}`, to: `g${g}/n${i}` });
    }
    edges.push({ id: `g${g}/rev`, from: `g${g}/n1`, to: `g${g}/n6` });
  }
  nodes.push({ id: "extra1" }, { id: "extra2" });
  assert.equal(nodes.length, 24);
  for (let i = 0; i < 20; i++) layoutFlow({ nodes, edges, groups });
  const runs = 200;
  const start = performance.now();
  for (let i = 0; i < runs; i++) layoutFlow({ nodes, edges, groups });
  const avg = (performance.now() - start) / runs;
  assert.ok(avg < 1, `average ${avg.toFixed(3)} ms`);
});

test("centers multi-reviewer alignTo clusters, handles sparse/bad options, insets, avoid-rects, and skip-column detours", () => {
  // Three reviewers aligned to one worker stay centered as a cluster rather than right-skewed.
  const cluster = layoutFlow({
    nodes: [
      { id: "w", w: 200, h: 80 },
      { id: "r1", w: 200, h: 80, band: 1, alignTo: ["w"] },
      { id: "r2", w: 200, h: 80, band: 1, alignTo: ["w"] },
      { id: "r3", w: 200, h: 80, band: 1, alignTo: ["w"] },
    ],
    edges: [{ id: "e1", from: "w", to: "r1" }, { id: "e2", from: "w", to: "r2" }, { id: "e3", from: "w", to: "r3" }],
  });
  const w = cluster.node("w"), r1 = cluster.node("r1"), r2 = cluster.node("r2"), r3 = cluster.node("r3");
  assert.ok(Math.abs(center(r2).x - center(w).x) <= 1, "middle reviewer centers directly under worker");
  assert.ok(r1.x + r1.w < r2.x && r2.x + r2.w < r3.x);

  // Sparse high band number and invalid/non-array inputs never throw or stall.
  const sparse = layoutFlow({
    nodes: [{ id: "a", band: 0 }, { id: "b", band: 9999, alignTo: "not-an-array" }],
    edges: [{ id: "e", from: "a", to: "b" }],
  }, { nodeW: -10, nodeH: NaN, maxPerCol: 0 });
  assert.equal(sparse.nodes.length, 2);
  assert.ok(Number.isFinite(sparse.width) && sparse.width > 0);
  assert.notEqual(
    flowGeometryKey({ nodes: [{ id: "a", alignTo: ["x,y"] }] }),
    flowGeometryKey({ nodes: [{ id: "a", alignTo: ["x", "y"] }] }),
  );
  assert.notEqual(layoutFlow({ nodes: [{ id: "a" }] }, { arrow: 6 }).signature, layoutFlow({ nodes: [{ id: "a" }] }, { arrow: 10 }).signature);

  // Column-skipping edge routes via bottom detour rather than straight through the middle card.
  const skip = layoutFlow({
    nodes: [{ id: "a" }, { id: "b" }, { id: "c" }],
    edges: [{ id: "ab", from: "a", to: "b" }, { id: "bc", from: "b", to: "c" }, { id: "ac", from: "a", to: "c" }],
  });
  assert.equal(skip.edge("ac").route, "hb");

  // fitView respects dock insets and placeLabel avoids already placed pills.
  const fitInset = fitView(cluster, 1000, 600, { min: 0.35, insets: { top: 44, right: 308, bottom: 16, left: 16 } });
  assert.ok(-fitInset.panX + cluster.width * fitInset.zoom <= 1000 - 308 + 1);
  const p1 = placeLabel(cluster, cluster.edge("e2"), "S1 · 검토 중");
  const p2 = placeLabel(cluster, cluster.edge("e2"), "S2 · 검토 중", { avoid: [p1] });
  assert.equal(overlaps(p1, p2), false, "second pill moves out of the first pill's rect");

  // Flat edgeless group with 5 agents lays out as a compact 2x3 grid that fits at 100% zoom on open.
  const flat5 = layoutFlow({
    nodes: [
      { id: "po", w: 172, h: 54 },
      ...Array.from({ length: 5 }, (_, i) => ({ id: `sub/a${i}`, group: "sub:direct", w: 228, h: 94 })),
    ],
    edges: [{ id: "stem", from: "po", to: "sub:direct", rank: false }],
    groups: [{ id: "sub:direct", label: "SUB-AGENTS · DIRECT" }],
  });
  const subNodes = flat5.nodes.filter(n => n.group === "sub:direct");
  assert.equal(new Set(subNodes.map(n => n.x)).size, 2, "5 flat agents stay in 2 columns for 100% zoom");
  assert.equal(new Set(subNodes.map(n => n.y)).size, 3, "5 flat agents stack into 3 rows");
  const fit5 = fitView(flat5, 1016, 520, { min: 0.25, max: 1, insets: { top: 42, right: 16, bottom: 16, left: 16 } });
  assert.equal(fit5.zoom, 1, `expected 5-agent 2x3 grid to open at 100% zoom, got ${fit5.zoom}`);
});

test("chain lanes, stack reservations, attached scale stubs, rail polylines, and geometry key invalidation", () => {
  // Preset-style stacked lane + shared band-1 reviewer.
  const presetGraph = {
    nodes: [
      { id: "po", w: 72, h: 32, band: 0, rank: 0 },
      { id: "fixer", w: 228, h: 85, band: 0, rank: 1, lane: "fixer", stack: true },
      { id: "reviewer", w: 228, h: 85, band: 0, rank: 1, lane: "fixer", stack: true },
      { id: "qa", w: 228, h: 85, band: 1, alignTo: ["fixer"] },
    ],
    edges: [
      { id: "po>fixer", from: "po", to: "fixer" },
      { id: "rev>fixer>reviewer", from: "fixer", to: "reviewer" },
      { id: "rev>fixer>qa", from: "fixer", to: "qa" },
    ],
    lanes: [{ id: "fixer", label: "1~N", stack: true }],
  };
  const presetL = layoutFlow(presetGraph);
  assert.deepEqual(presetL.dropped, []);
  assert.equal(presetL.lanes.length, 1);
  const lane = presetL.lane("fixer");
  const fixer = presetL.node("fixer"), reviewer = presetL.node("reviewer"), qa = presetL.node("qa");
  assert.equal(lane.tabW, FLOW_DEFAULTS.laneTabW);
  assert.equal(lane.kind, "chain");
  assert.equal(fixer.x, lane.x + lane.tabW - 1 + FLOW_DEFAULTS.bundlePad, "first card sits inside the frame padding");
  assert.equal(reviewer.x, fixer.x + fixer.w + FLOW_DEFAULTS.chainGap, "stages keep room for the arrow between them");
  assert.equal(fixer.y, reviewer.y);
  assert.equal(fixer.dockLeft, false, "chain cards keep their own full outline");
  assert.equal(reviewer.dockLeft, false);
  assert.equal(lane.w, 30 - 1 + 8 + 228 + 32 + 228 + 8);
  assert.equal(lane.h, 8 + 85 + 8);
  // Incoming PO edge snaps cleanly to the outer left edge of the lane tab, never crossing over it.
  assert.equal(presetL.edge("po>fixer").x2, lane.x);
  // The stage-to-stage edge is a plain arrow from the first card's right side to the second card's left side.
  const stepEdge = presetL.edge("rev>fixer>reviewer");
  assert.equal(stepEdge.route, "h");
  assert.equal(stepEdge.x1, fixer.x + fixer.w);
  assert.equal(stepEdge.x2, reviewer.x);
  assert.equal(stepEdge.y1, stepEdge.y2);
  assert.ok(stepEdge.arrowTo, "the arrow has a head at the reviewer");
  // An outward edge from the first stage leaves at the lane's right edge instead of crossing the reviewer.
  const sideL = layoutFlow({ ...presetGraph, nodes: [...presetGraph.nodes.slice(0, 3), { id: "next", w: 228, h: 85, band: 0 }], edges: [...presetGraph.edges.slice(0, 2), { id: "fixer>next", from: "fixer", to: "next" }] });
  assert.equal(sideL.edge("fixer>next").x1, sideL.lane("fixer").x + sideL.lane("fixer").w);
  // Stack offset reserves +8px so band-1 reviewer sits cleanly below the stacked sheets.
  assert.ok(qa.y >= lane.y + lane.h + FLOW_DEFAULTS.stackOffset + FLOW_DEFAULTS.bandGap - 1);

  // Live lanes + bottom-exiting collector rail + attached scale-out stub.
  const liveRailGraph = {
    groups: [{ id: "run:r1", label: "SENTRY · #R1" }],
    lanes: [{ id: "r1/fixer#1", label: "#1" }, { id: "r1/fixer#2", label: "#2" }],
    nodes: [
      { id: "po", w: 172, h: 54 },
      { id: "r1/fixer-1", group: "run:r1", w: 228, h: 94, lane: "r1/fixer#1" },
      { id: "r1/reviewer-1", group: "run:r1", w: 228, h: 94, lane: "r1/fixer#1" },
      { id: "r1/fixer-2", group: "run:r1", w: 228, h: 94, lane: "r1/fixer#2" },
      { id: "r1/reviewer-2", group: "run:r1", w: 228, h: 94, lane: "r1/fixer#2" },
      { id: "r1/slot:fixer", group: "run:r1", h: 18, attachBelow: "r1/fixer#2" },
      { id: "r1/qa", group: "run:r1", w: 228, h: 94, band: 1, alignTo: ["r1/fixer-1", "r1/fixer-2"] },
    ],
    edges: [
      { id: "stem", from: "po", to: "run:r1", rank: false },
      { id: "step1", from: "r1/fixer-1", to: "r1/reviewer-1", rank: false },
      { id: "step2", from: "r1/fixer-2", to: "r1/reviewer-2", rank: false },
      { id: "rail1", from: "r1/fixer-1", to: "r1/qa", route: "rail", rank: false },
      { id: "rail2", from: "r1/fixer-2", to: "r1/qa", route: "rail", rank: false },
    ],
  };
  const liveL = layoutFlow(liveRailGraph);
  assert.deepEqual(liveL.dropped, []);
  const l1 = liveL.lane("r1/fixer#1"), l2 = liveL.lane("r1/fixer#2"), stub = liveL.node("r1/slot:fixer");
  const grp = liveL.group("run:r1");
  assert.equal(l2.y - (l1.y + l1.h), FLOW_DEFAULTS.laneGap, "lanes pack tightly at laneGap");
  assert.equal(stub.x, l2.x, "attached stub aligns with lane tab left edge");
  assert.equal(stub.w, l2.w, "attached stub automatically spans full lane width");
  assert.ok(stub.y >= l2.y + l2.h + FLOW_DEFAULTS.laneGap + 6 - 1, "stub below bottom-rail lane keeps extra clearance");
  const r1e = liveL.edge("rail1"), r2e = liveL.edge("rail2");
  assert.equal(r1e.route, "rail");
  assert.equal(r1e.points.length, 6, "first stage exits bottom -> gap -> shared vertical rail -> bandGap -> target top");
  assert.equal(r1e.x1, liveL.node("r1/fixer-1").x + liveL.node("r1/fixer-1").w - 12, "bottom exit sits 12px left of the card's right edge");
  assert.equal(r1e.y1, liveL.node("r1/fixer-1").y + liveL.node("r1/fixer-1").h, "bottom exit starts at the card");
  assert.equal(r1e.points[1][1], l1.y + l1.h + FLOW_DEFAULTS.laneGap / 2, "the rail turns in the gap below the lane frame");
  assert.equal(r1e.points[2][0], r2e.points[2][0], "both instances share one vertical collector rail X");
  assert.equal(r1e.x2, r2e.x2, "both rail edges converge onto one shared target top port");
  assert.ok(r1e.points[2][0] < grp.x + grp.w, "collector rail stays inside its framed group region");

  // Geometry memo key must invalidate when lane, stack, attachBelow, or route changes.
  const withoutLane = { ...presetGraph, nodes: presetGraph.nodes.map(({ lane: _l, ...rest }) => rest), lanes: [] };
  assert.notEqual(flowGeometryKey(presetGraph), flowGeometryKey(withoutLane));
  const withoutStack = { ...presetGraph, nodes: presetGraph.nodes.map(n => ({ ...n, stack: false })), lanes: [{ id: "fixer", label: "1~N", stack: false }] };
  assert.notEqual(flowGeometryKey(presetGraph), flowGeometryKey(withoutStack));
  const withoutAttach = { ...liveRailGraph, nodes: liveRailGraph.nodes.map(({ attachBelow: _a, ...rest }) => rest) };
  assert.notEqual(flowGeometryKey(liveRailGraph), flowGeometryKey(withoutAttach));
  // PO -> stacked lane horizontal edge stays level within 0.5px integer parity (not skewed by +8px stack sheets).
  assert.ok(Math.abs(presetL.edge("po>fixer").y1 - presetL.edge("po>fixer").y2) <= 0.5, "PO -> stacked lane wire stays horizontal");
  // The bottom-exit rail omits arrowFrom so a reverse fail arrow never sits inside the frame padding.
  assert.equal(r1e.arrowFrom, null);
  // neighborsOf includes lane siblings and attachBelow target family.
  assert.equal(neighborsOf(liveL, "r1/slot:fixer").nodes.has("r1/fixer-2"), true);
  assert.equal(neighborsOf(liveL, "r1/slot:fixer").nodes.has("r1/reviewer-2"), true);
});

test("2D parallel lanes stack same-stage partners vertically, multi-subcolumn rails stay collision-free, and gutter edges clear obstacles", () => {
  // R9: One 1~N anchor with 3 parallel 1:1 reviewers stacks reviewers vertically inside laneCol 1.
  const parLane = layoutFlow({
    nodes: [
      { id: "po", w: 72, h: 32, band: 0, rank: 0 },
      { id: "fixer", w: 228, h: 85, band: 0, rank: 1, lane: "fixer", laneCol: 0, stack: true },
      { id: "rev-a", w: 228, h: 85, band: 0, rank: 1, lane: "fixer", laneCol: 1, stack: true },
      { id: "rev-b", w: 228, h: 85, band: 0, rank: 1, lane: "fixer", laneCol: 1, stack: true },
      { id: "rev-c", w: 228, h: 85, band: 0, rank: 1, lane: "fixer", laneCol: 1, stack: true },
    ],
    edges: [
      { id: "po>fixer", from: "po", to: "fixer" },
      { id: "d1", from: "fixer", to: "rev-a" },
      { id: "d2", from: "fixer", to: "rev-b" },
      { id: "d3", from: "fixer", to: "rev-c" },
    ],
    lanes: [{ id: "fixer", label: "1~N", stack: true }],
  });
  const fx = parLane.node("fixer"), ra = parLane.node("rev-a"), rb = parLane.node("rev-b"), rc = parLane.node("rev-c");
  assert.equal(ra.x, rb.x);
  assert.equal(rb.x, rc.x, "all 3 parallel paired reviewers share one column X");
  assert.equal(rb.y, ra.y + ra.h + FLOW_DEFAULTS.bundleGap, "parallel partners stack with the bundle gap");
  assert.equal(rc.y, rb.y + rb.h + FLOW_DEFAULTS.bundleGap);
  assert.equal(fx.h, 85, "the anchor keeps its own height");
  assert.equal(fx.y + fx.h / 2, rb.y + rb.h / 2, "the anchor centers on its parallel partners");
  // Each arrow leaves the anchor's right side and lands on its own reviewer's left side.
  for (const [eid, rev] of [["d1", ra], ["d2", rb], ["d3", rc]]) {
    const e = parLane.edge(eid);
    assert.equal(e.route, "h");
    assert.equal(e.x1, fx.x + fx.w);
    assert.equal(e.x2, rev.x);
    assert.equal(e.y2, rev.y + rev.h / 2);
  }
  assert.ok(parLane.edge("d1").y1 < parLane.edge("d2").y1 && parLane.edge("d2").y1 < parLane.edge("d3").y1, "the three ports on the anchor fan out in reviewer order");

  // An arrow that skips a stage runs under the cards, inside the frame, and touches no card in between.
  const skipL = layoutFlow({
    nodes: [
      { id: "fixer", w: 228, h: 85, lane: "fixer", laneCol: 0 },
      { id: "rev", w: 228, h: 85, lane: "fixer", laneCol: 1 },
      { id: "tester", w: 228, h: 85, lane: "fixer", laneCol: 2 },
    ],
    edges: [
      { id: "review", from: "fixer", to: "rev" },
      { id: "take", from: "fixer", to: "tester" },
    ],
    lanes: [{ id: "fixer", label: "1~N" }],
  });
  const take = skipL.edge("take"), skipLane = skipL.lane("fixer"), mid = skipL.node("rev");
  assert.equal(take.route, "bypass");
  assert.equal(take.points.length, 4);
  const runY = take.points[1][1];
  assert.ok(runY > mid.y + mid.h && runY < skipLane.y + skipLane.h, "the run sits between the cards' bottom and the frame's bottom");
  assert.equal(take.y2, skipL.node("tester").y + 85, "it enters the target from below");
  assert.equal(parLane.lane("fixer").h, 8 + 3 * 85 + 2 * 8 + 8, "a chain without a skipping arrow reserves no extra height");

  // Multi-subcolumn collector rail (5 scalable lanes -> 4 in subCol 0, 1 in subCol 1): rail 0 never pierces subCol 1!
  const multi = layoutFlow({
    groups: [{ id: "run:r1" }],
    lanes: [1, 2, 3, 4, 5].map(k => ({ id: `l${k}`, label: `#${k}` })),
    nodes: [
      { id: "po", w: 172, h: 54 },
      ...[1, 2, 3, 4, 5].map(k => ({ id: `d${k}`, group: "run:r1", w: 228, h: 94, lane: `l${k}`, laneCol: 0 })),
      { id: "qa", group: "run:r1", w: 228, h: 94, band: 1, alignTo: ["d1", "d2", "d3", "d4", "d5"] },
    ],
    edges: [
      { id: "stem", from: "po", to: "run:r1", rank: false },
      ...[1, 2, 3, 4, 5].map(k => ({ id: `r${k}`, from: `d${k}`, to: "qa", route: "rail", rank: false })),
    ],
  });
  const e2 = multi.edge("r2"), e5 = multi.edge("r5"), l5 = multi.lane("l5");
  const rail0X = e2.points[1][0], rail1X = e5.points[1][0];
  assert.ok(rail0X < l5.x, `subCol 0 rail (${rail0X}) must stay strictly left of subCol 1 lane (${l5.x})`);
  assert.ok(rail1X > l5.x + l5.w, `subCol 1 rail (${rail1X}) sits right of subCol 1 lane`);
  assert.equal(e2.x2, e5.x2, "both subcolumn rails merge cleanly into one shared target port on qa");

  // Gutter edge from PO to band 2 avoids band 1 obstacles sitting directly beneath PO.
  const gutterL = layoutFlow({
    nodes: [
      { id: "po", w: 72, h: 32, band: 0, rank: 0 },
      { id: "dev", w: 228, h: 85, band: 0, rank: 1, lane: "dev", laneCol: 0, stack: true },
      { id: "qa1", w: 228, h: 85, band: 1, alignTo: ["dev"] },
      { id: "qa2", w: 228, h: 85, band: 1, alignTo: ["dev"] },
      { id: "qa3", w: 228, h: 85, band: 1, alignTo: ["dev"] },
      { id: "loose1", w: 228, h: 85, band: 2 },
    ],
    edges: [
      { id: "po>dev", from: "po", to: "dev" },
      { id: "m1", from: "po", to: "loose1", route: "gutter", rank: false },
    ],
    lanes: [{ id: "dev", label: "1~N", stack: true }],
  });
  const m1 = gutterL.edge("m1"), qa1 = gutterL.node("qa1");
  assert.equal(m1.route, "gutter");
  // Vertical drop segment must not pass horizontally inside qa1's rect.
  const dropSegX = m1.points[2][0];
  assert.ok(dropSegX < qa1.x || dropSegX > qa1.x + qa1.w, `gutter drop X (${dropSegX}) clears band-1 obstacle qa1 [${qa1.x}..${qa1.x + qa1.w}]`);

  // A downward wire with no route of its own goes around a card standing under its source,
  // and a source inside a chain turns below the chain's frame.
  const blockedL = layoutFlow({
    nodes: [
      { id: "po", w: 72, h: 32, band: 0, rank: 0 },
      { id: "fixer", w: 228, h: 85, band: 0, rank: 1, lane: "fixer", laneCol: 0 },
      { id: "rev", w: 228, h: 85, band: 0, rank: 1, lane: "fixer", laneCol: 1 },
      { id: "release", w: 228, h: 85, band: 0, rank: 1 },
      { id: "qa", w: 228, h: 85, band: 1, alignTo: ["fixer"] },
    ],
    edges: [
      { id: "po>fixer", from: "po", to: "fixer" },
      { id: "po>release", from: "po", to: "release" },
      { id: "step", from: "fixer", to: "rev" },
      { id: "down", from: "fixer", to: "qa" },
    ],
    lanes: [{ id: "fixer", label: "1~N" }],
  });
  const down = blockedL.edge("down"), rel = blockedL.node("release"), chain = blockedL.lane("fixer");
  assert.ok(rel.y > chain.y && down.x1 > rel.x && down.x1 < rel.x + rel.w, "the fixture puts release straight under the source");
  assert.equal(down.route, "gutter");
  const segs = down.points.slice(1).map((p, i) => [down.points[i], p]);
  const hits = segs.filter(([[ax, ay], [bx, by]]) => Math.max(ax, bx) > rel.x && Math.min(ax, bx) < rel.x + rel.w
    && Math.max(ay, by) > rel.y && Math.min(ay, by) < rel.y + rel.h);
  assert.deepEqual(hits, [], "no segment of the wire enters release");
  assert.ok(down.points[1][1] > chain.y + chain.h && down.points[1][1] < rel.y, "it turns between the chain frame and release");
  assert.ok(down.points[2][0] < chain.x, "it runs down left of the chain's tab");

  // A curve that would cut through another lane's box takes the gutter, and its sibling to the same band joins the trunk.
  const boxL = layoutFlow({
    nodes: [
      { id: "po", w: 72, h: 32, band: 0, rank: 0 },
      { id: "fixer", w: 228, h: 85, band: 0, rank: 1, lane: "fixer", laneCol: 0 },
      { id: "rev", w: 228, h: 85, band: 0, rank: 1, lane: "fixer", laneCol: 1 },
      { id: "near", w: 228, h: 85, band: 1 },
      { id: "far", w: 228, h: 85, band: 1 },
    ],
    edges: [
      { id: "po>fixer", from: "po", to: "fixer" },
      { id: "step", from: "fixer", to: "rev" },
      { id: "near", from: "po", to: "near", rank: false },
      { id: "far", from: "po", to: "far", rank: false },
    ],
    lanes: [{ id: "fixer", label: "1~N", stack: true }],
  });
  const box = boxL.lane("fixer"), far = boxL.edge("far");
  assert.equal(far.route, "gutter");
  assert.equal(boxL.edge("near").route, "gutter", "the unblocked sibling shares the trunk");
  assert.ok(far.points.every(([x, y]) => x < box.x || y > box.y + box.h + 8), "no corner of the wire lies in the lane box or its stack sheets");
  assert.equal(boxL.edge("near").x1, far.x1, "both leave the card from one port");
});

test("peer bundles lay out undocked cards vertically inside dashed frames with row-budget-4 subcolumns and top-trunk entry", () => {
  const bundlePreset = layoutFlow({
    nodes: [
      { id: "po", w: 72, h: 32, band: 0, rank: 0 },
      { id: "pod-fe", w: 228, h: 85, band: 0, rank: 1, lane: "bundle:pod", stack: true },
      { id: "pod-be", w: 228, h: 85, band: 0, rank: 1, lane: "bundle:pod", stack: true },
      { id: "pod-qa", w: 228, h: 85, band: 0, rank: 1, lane: "bundle:pod", stack: true },
    ],
    edges: [
      { id: "po>pod-fe", from: "po", to: "pod-fe" },
      { id: "po>pod-be", from: "po", to: "pod-be" },
      { id: "po>pod-qa", from: "po", to: "pod-qa" },
    ],
    lanes: [{ id: "bundle:pod", kind: "bundle", label: "1~N", stack: true }],
  });
  const bl = bundlePreset.lane("bundle:pod");
  assert.equal(bl.kind, "bundle");
  assert.equal(bl.w, 273, "30 - 1 + 8 + 228 + 8 = 273px");
  assert.equal(bl.h, 287, "8 + 85 + 8 + 85 + 8 + 85 + 8 = 287px");
  const fe = bundlePreset.node("pod-fe"), be = bundlePreset.node("pod-be"), qa = bundlePreset.node("pod-qa");
  assert.equal(fe.dockLeft, false, "peer bundle cards stay undocked with full rounded corners");
  assert.equal(be.y - (fe.y + fe.h), FLOW_DEFAULTS.bundleGap);
  assert.equal(qa.y - (be.y + be.h), FLOW_DEFAULTS.bundleGap);
  // All 3 PO -> bundle edges converge onto one single tab left port.
  assert.equal(bundlePreset.edge("po>pod-fe").x2, bl.x);
  assert.equal(bundlePreset.edge("po>pod-be").x2, bl.x);
  assert.equal(bundlePreset.edge("po>pod-fe").y2, bundlePreset.edge("po>pod-qa").y2);

  // Live 3-card bundles pack side-by-side (row budget 4 -> 1 bundle per subcolumn) with top-trunk entry on subCol >= 1.
  const multiBundles = layoutFlow({
    groups: [{ id: "run:r1" }],
    lanes: [
      { id: "r1/bundle:pod#1", kind: "bundle", label: "#1" },
      { id: "r1/bundle:pod#2", kind: "bundle", label: "#2" },
    ],
    nodes: [
      { id: "po", w: 172, h: 54 },
      { id: "r1/fe-1", group: "run:r1", w: 228, h: 94, lane: "r1/bundle:pod#1" },
      { id: "r1/be-1", group: "run:r1", w: 228, h: 94, lane: "r1/bundle:pod#1" },
      { id: "r1/qa-1", group: "run:r1", w: 228, h: 94, lane: "r1/bundle:pod#1" },
      { id: "r1/fe-2", group: "run:r1", w: 228, h: 94, lane: "r1/bundle:pod#2" },
      { id: "r1/be-2", group: "run:r1", w: 228, h: 94, lane: "r1/bundle:pod#2" },
      { id: "r1/qa-2", group: "run:r1", w: 228, h: 94, lane: "r1/bundle:pod#2" },
    ],
    edges: [
      { id: "stem", from: "po", to: "run:r1", rank: false },
      { id: "po>fe-2", from: "po", to: "r1/fe-2", rank: false },
    ],
  });
  const b1 = multiBundles.lane("r1/bundle:pod#1"), b2 = multiBundles.lane("r1/bundle:pod#2");
  assert.ok(b2.x > b1.x + b1.w, "3-card bundles sit side-by-side across subcolumns");
  assert.equal(b1.y, b2.y);
  const trunk = multiBundles.edge("po>fe-2");
  assert.equal(trunk.route, "trunk", "subCol >= 1 bundle incoming edge uses top trunk");
  assert.equal(trunk.x2, b2.x + Math.round(b2.tabW / 2));
  assert.equal(trunk.y2, b2.y);
});

test("trimSharedLead leaves each stretch of a shared trunk to one polyline", async () => {
  const { trimSharedLead } = await import(`data:text/javascript;base64,${source.toString("base64")}`);
  const advisor = [[56, 70], [56, 206], [124, 206], [124, 220]];
  const reporter = [[56, 70], [56, 206], [344, 206], [344, 220]];

  assert.equal(trimSharedLead(advisor, []), advisor, "nothing drawn yet: untouched");
  assert.deepEqual(trimSharedLead(reporter, [advisor]), [[124, 206], [344, 206], [344, 220]],
    "the later, longer edge starts where the earlier one turns away");
  assert.deepEqual(trimSharedLead(reporter, [advisor], 4), [[120, 206], [344, 206], [344, 220]],
    "back covers the stretch the earlier edge's rounded corner leaves bare");
  assert.deepEqual(trimSharedLead(advisor, [reporter]), [[124, 206], [124, 220]],
    "the later, shorter edge keeps only its own branch");
  assert.ok(trimSharedLead([[56, 70], [56, 150]], [advisor]).length < 2, "fully covered: nothing left to stroke");
  assert.equal(trimSharedLead(advisor, [[[0, 0], [56, 206]]]), advisor, "another start: untouched");
  const side = [[56, 70], [200, 70]];
  assert.equal(trimSharedLead(side, [advisor]), side, "same start, different direction: untouched");
});

test("flow-canvas floating dock toggles open and closed cleanly", async () => {
  const nodes = [];
  const makeNode = (kind, id = null) => {
    const rec = { kind, id, children: [], onClick: null };
    nodes.push(rec);
    const proxy = new Proxy(rec, {
      get(target, prop) {
        if (prop === "id") return val => { target.id = val; return proxy; };
        if (prop === "child") return c => { if (c != null) target.children.push(c); return proxy; };
        if (prop === "children") return list => { if (Array.isArray(list)) target.children.push(...list.filter(x => x != null)); return proxy; };
        if (prop === "when") return (cond, fn) => (cond ? fn(proxy) : proxy);
        if (prop === "on_click") return fn => { target.onClick = fn; return proxy; };
        if (prop === "click") return (e, cx) => target.onClick?.(e, cx);
        if (prop === "build") return () => ({});
        if (prop in target) return target[prop];
        return () => proxy;
      },
    });
    return proxy;
  };
  const pathStub = () => new Proxy({}, { get: (_t, p) => (p === "build" ? () => ({}) : () => pathStub()) });
  const PathBuilderStub = Object.assign(function PathBuilder() { return pathStub(); }, { stroke: pathStub, fill: pathStub });
  const hadWindow = Object.prototype.hasOwnProperty.call(globalThis, "window");
  const prevWindow = globalThis.window;
  globalThis.window = { paint_path: () => makeNode("paint") };
  globalThis.__flowCanvasTestMocks = {
    gpuiKit: { div: () => makeNode("div"), image: () => makeNode("image"), svg: () => makeNode("svg"), PathBuilder: PathBuilderStub },
    gpuiBase: { h_flex: () => makeNode("h_flex"), v_flex: () => makeNode("v_flex"), Button: { new: id => makeNode("button", id) } },
    herdr: { settings: () => ({ zoom: 1 }) },
  };
  const canvasSource = (await readFile(new URL("../../herdr/lib/flow-canvas.js", import.meta.url), "utf8"))
    .replace(/import \{[^}]+\} from "gpui-kit";/, 'const { div, image, svg, PathBuilder } = globalThis.__flowCanvasTestMocks.gpuiKit;')
    .replace(/import \{[^}]+\} from "gpui-base";/, 'const { h_flex, v_flex, Button } = globalThis.__flowCanvasTestMocks.gpuiBase;')
    .replace(/import \{[^}]+\} from "herdr";/, 'const { settings } = globalThis.__flowCanvasTestMocks.herdr;')
    .replace('from "./flow-layout.js";', `from "data:text/javascript;base64,${source.toString("base64")}";`);
  const { createFlowCanvas } = await import(`data:text/javascript;base64,${Buffer.from(canvasSource).toString("base64")}`);
  try {
    const canvas = createFlowCanvas({ id: "run-flow" });
    const theme = { background: "#ffffff", chrome: "#f5f5f5", foreground: "#111111", muted: "#666666", dim: "#999999", border: "#dddddd", hover: "#eeeeee", selected: "#e5e5e5", working: "#2e7d32", blocked: "#d32f2f", ansi1: "#d32f2f", ansi2: "#2e7d32", ansi3: "#ed6c02", ansi4: "#0288d1", ansi6: "#00838f" };
    const graph = {
      nodes: [{ id: "dev", w: 200, h: 80 }, { id: "dev-2", w: 200, h: 80 }],
      edges: [],
      groups: [],
    };
    const spec = {
      graph,
      theme,
      node: n => ({ title: n.id, status: "working" }),
      edge: () => ({}),
      dock: [
        { id: "dev", status: "working", title: "dev", tag: "#c7ff6c", text: "S1 working" },
        { id: "dev-2", status: "working", title: "dev-2", tag: "#c7ff6c", text: "S2 working" },
      ],
    };
    let notified = 0;
    const cx = { notify: () => { notified++; }, stop_propagation: () => {} };

    // Starts open with panel, rows, and close header button.
    nodes.length = 0;
    canvas.render(cx, spec);
    assert.equal(canvas.dockOpen, true);
    assert.ok(nodes.some(n => n.id === "run-flow-dock-panel"));
    assert.ok(nodes.some(n => n.id === "run-flow-dock-dev"));
    const closeBtn = nodes.find(n => n.id === "run-flow-dock-close");
    assert.ok(closeBtn);

    // Clicking close hides panel & rows and shows compact collapsed pill.
    closeBtn.onClick(null, cx);
    assert.equal(canvas.dockOpen, false);
    assert.equal(notified, 1);
    nodes.length = 0;
    canvas.render(cx, spec);
    assert.equal(nodes.some(n => n.id === "run-flow-dock-panel"), false);
    assert.equal(nodes.some(n => n.id === "run-flow-dock-dev"), false);
    const openPill = nodes.find(n => n.id === "run-flow-dock-open");
    assert.ok(openPill);
    assert.ok(nodes.some(n => n.children.includes("활성 2")));

    // Clicking collapsed pill reopens panel & rows.
    openPill.onClick(null, cx);
    assert.equal(canvas.dockOpen, true);
    assert.equal(notified, 2);
    nodes.length = 0;
    canvas.render(cx, spec);
    assert.ok(nodes.some(n => n.id === "run-flow-dock-panel"));
    assert.ok(nodes.some(n => n.id === "run-flow-dock-dev"));

    // Programmatic setDockOpen works too.
    canvas.setDockOpen(false);
    assert.equal(canvas.dockOpen, false);
    nodes.length = 0;
    canvas.render(cx, spec);
    assert.equal(nodes.some(n => n.id === "run-flow-dock-panel"), false);
    assert.ok(nodes.some(n => n.id === "run-flow-dock-open"));
  } finally {
    delete globalThis.__flowCanvasTestMocks;
    if (hadWindow) globalThis.window = prevWindow;
    else delete globalThis.window;
  }
});
