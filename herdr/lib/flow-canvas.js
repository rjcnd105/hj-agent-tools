// GPUI renderer for flow-layout.js graphs: a calm graphite wiring diagram where only live,
// blocked and failed things carry color. Owns zoom, pan, selection, hover and the Path caches;
// modes hand it a graph plus view-model callbacks. `just herdr-mods` copies it next to main.js.
import { div, image, svg, PathBuilder } from "gpui-kit";
import { h_flex, v_flex, Button } from "gpui-base";
import { settings } from "herdr";
import {
  centerOn as centerView, clampPan, fitView, flowGeometryKey, layoutFlow, neighborsOf, placeLabel, quantizeZoom,
  trimSharedLead, zoomAt,
} from "./flow-layout.js";

const ZOOM_STEPS = [0.25, 0.35, 0.5, 0.65, 0.8, 1, 1.25, 1.5, 1.75];
const GRID = 24;
const MAX_PILLS = 4;
const LAYER_CACHE = 3;
const SPINNER = "mods/workspace-chrome/spinner.svg";
const TINT_ICONS = new Set(["pi", "codex", "shell", "program", "agent"]);

function renderIcon(icon, size, color) {
  if (!icon) return null;
  const path = icon.includes("/") ? icon : `icons/${icon}.svg`;
  if (TINT_ICONS.has(icon)) return svg(path).size(size).flex_none().text_color(color);
  return image(path).size(size).flex_none();
}

function rgb(color) {
  const m = /^#([0-9a-f]{6})/i.exec(String(color ?? ""));
  if (!m) return null;
  const n = parseInt(m[1], 16);
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
}

const hex = c => `#${c.map(v => Math.round(Math.max(0, Math.min(255, v))).toString(16).padStart(2, "0")).join("")}`;

/** Opaque blend of two `#rrggbb[aa]` colors (alpha ignored); falls back to `a` when unparsable. */
export function mix(a, b, t) {
  const x = rgb(a), y = rgb(b);
  if (!x) return a;
  if (!y) return hex(x);
  return hex(x.map((v, i) => v + (y[i] - v) * t));
}

/** WCAG relative luminance of `#rrggbb[aa]`, .5 when unparsable. */
export function luminance(color) {
  const c = rgb(color);
  if (!c) return 0.5;
  const [r, g, b] = c.map(v => {
    const s = v / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

let themeMemo = { key: null, value: null };

/** Canvas neutrals derived from paper (`popover`) and ink (`foreground`); state colors stay Herdr's. */
export function flowTheme(t) {
  const key = [t.popover, t.background, t.foreground, t.muted, t.dim, t.working, t.blocked, t.done, t.idle, t.ansi1, t.hover].join("|");
  if (themeMemo.key === key) return themeMemo.value;
  const P = mix(t.popover ?? t.background, "#000000", 0), I = t.foreground;
  const dark = luminance(P) < 0.4;
  const well = dark ? mix(P, "#000000", 0.36) : mix(P, I, 0.055);
  const card = P;
  // On light paper, pastel status tokens (#facc15, #34d399) have <2:1 contrast on strokes/spinners.
  const inkStatus = c => (!dark && luminance(c) > 0.35 ? mix(c, "#000000", 0.34) : c);
  const rawHover = t.hover ? mix(t.hover, "#000000", 0) : null;
  const hover = rawHover && Math.abs(luminance(rawHover) - luminance(card)) >= 0.025
    ? rawHover
    : mix(card, I, dark ? 0.1 : 0.06);
  const value = {
    dark, well, card, ink: I, muted: t.muted ?? I, dim: t.dim ?? I,
    region: dark ? mix(well, P, 0.35) : mix(well, P, 0.55),
    regionBorder: mix(well, I, dark ? 0.14 : 0.15),
    hair: mix(card, I, dark ? 0.12 : 0.12),
    hairStrong: mix(card, I, dark ? 0.24 : 0.22),
    gridDot: mix(well, I, dark ? 0.09 : 0.1),
    edge: mix(well, I, dark ? 0.22 : 0.3),
    stackFill: mix(card, well, 0.5),
    faint: mix(card, t.dim ?? I, 0.6),
    working: t.working, blocked: t.blocked, done: t.done, idle: t.idle ?? t.dim, fail: t.ansi1,
    workingStroke: inkStatus(t.working),
    blockedStroke: inkStatus(t.blocked),
    doneStroke: inkStatus(t.done),
    failStroke: inkStatus(t.ansi1),
    liveFill: mix(card, t.working, dark ? 0.1 : 0.11),
    needFill: mix(card, t.blocked, dark ? 0.14 : 0.18),
    failFill: mix(card, t.ansi1, dark ? 0.12 : 0.08),
    hover,
    on: c => (luminance(c) > 0.45 ? "#111111" : "#ffffff"),
    mono: String(settings()?.font_family ?? ""),
  };
  themeMemo = { key, value };
  return value;
}

const fsz = (base, z) => Math.round(base * z * 2) / 2;

/** The status glyph shared by cards, the dock and a mode's inspector. */
export function flowGlyph(ft, status, k = 1) {
  if (status === "none") return div().flex_none();
  if (status === "working") return svg(SPINNER).size(Math.round(12 * k)).flex_none().text_color(ft.workingStroke).spin(900);
  if (status === "blocked" || status === "error") {
    const c = status === "error" ? ft.fail : ft.blocked;
    const sc = status === "error" ? ft.failStroke : ft.blockedStroke;
    return div().size(Math.round(14 * k)).flex_none().rounded(4).bg(c).border_1().border_color(sc)
      .flex().items_center().justify_center()
      .text_size(fsz(10, k)).font_bold().text_color(ft.on(c)).child("!");
  }
  if (status === "listening") return div().size(7).mx(2).flex_none().rounded(4).bg(ft.doneStroke);
  if (status === "done") return div().size(7).mx(2).flex_none().rounded(4).bg(ft.doneStroke);
  return div().size(6).mx(2).flex_none().rounded(3).border(1.5).border_color(ft.idle);
}

const hexagon = (cx, cy, r) => Array.from({ length: 6 }, (_, i) => {
  const a = (i * Math.PI) / 3;
  return [cx + r * Math.cos(a), cy + r * Math.sin(a)];
});

function curve(pb, e, arrow, z) {
  if (Array.isArray(e.points) && e.points.length >= 2) {
    const raw = e.points.map(([x, y]) => [x, y]);
    if (arrow === "from" && e.baseFrom && Math.hypot(raw[1][0] - raw[0][0], raw[1][1] - raw[0][1]) >= 11) {
      raw[0] = [e.baseFrom.x, e.baseFrom.y];
    }
    if (arrow === "to" && e.baseTo && Math.hypot(raw.at(-1)[0] - raw.at(-2)[0], raw.at(-1)[1] - raw.at(-2)[1]) >= 11) {
      raw[raw.length - 1] = [e.baseTo.x, e.baseTo.y];
    }
    const pts = [raw[0]];
    for (let i = 1; i < raw.length; i++) {
      if (Math.hypot(raw[i][0] - pts.at(-1)[0], raw[i][1] - pts.at(-1)[1]) > 0.5) pts.push(raw[i]);
    }
    if (pts.length < 2) return pb;
    pb = pb.move_to(pts[0][0] * z, pts[0][1] * z);
    const maxR = 4 * z;
    for (let i = 1; i < pts.length - 1; i++) {
      const [px, py] = pts[i - 1], [cx, cy] = pts[i], [nx, ny] = pts[i + 1];
      const dx1 = cx - px, dy1 = cy - py, len1 = Math.hypot(dx1, dy1);
      const dx2 = nx - cx, dy2 = ny - cy, len2 = Math.hypot(dx2, dy2);
      const r = Math.min(maxR, len1 * z * 0.45, len2 * z * 0.45);
      if (r >= 0.75 && len1 > 0 && len2 > 0) {
        const bx = cx * z - (dx1 / len1) * r, by = cy * z - (dy1 / len1) * r;
        const ax = cx * z + (dx2 / len2) * r, ay = cy * z + (dy2 / len2) * r;
        pb = pb.line_to(bx, by).curve_to(ax, ay, cx * z, cy * z);
      } else {
        pb = pb.line_to(cx * z, cy * z);
      }
    }
    return pb.line_to(pts.at(-1)[0] * z, pts.at(-1)[1] * z);
  }
  const s = arrow === "from" ? e.baseFrom : { x: e.x1, y: e.y1 };
  const t = arrow === "to" ? e.baseTo : { x: e.x2, y: e.y2 };
  return pb.move_to(s.x * z, s.y * z).cubic_bezier_to(t.x * z, t.y * z, e.c1x * z, e.c1y * z, e.c2x * z, e.c2y * z);
}

function heads(pb, e, arrow, z) {
  const tri = arrow === "to" ? e.arrowTo : arrow === "from" ? e.arrowFrom : null;
  return tri ? pb.add_polygon(tri.map(([x, y]) => [x * z, y * z]), true) : pb;
}

const quietWidth = z => Math.max(1, 1.25 * z);

// One batch per (signature, zoom, edge partition): every quiet edge in one Path, every soft one in
// another, their heads and the connected ports (rings) in two more.
function buildLayer(L, z, classes) {
  let quiet = PathBuilder.stroke(quietWidth(z)), soft = PathBuilder.stroke(quietWidth(z)).dash_array([2, 5]);
  const liveW = Math.max(1.25, 1.75 * Math.min(1, z + 0.15));
  let liveStroke = PathBuilder.stroke(liveW), failStroke = PathBuilder.stroke(liveW).dash_array([5, 4]);
  let head = PathBuilder.fill(), liveHead = PathBuilder.fill(), failHead = PathBuilder.fill();
  const r = 2.5 * Math.max(0.8, z);
  let portsFill = PathBuilder.fill(), ports = PathBuilder.stroke(Math.max(1, r * 0.4));
  const seenPorts = new Set();
  const seenHeads = new Set();
  const seenStrokes = new Set();
  // Soft edges that share a trunk (PO -> several direct roles) stroke it once, so every dashed
  // run keeps the same gap. 4 is curve()'s corner radius in layout units.
  const softDrawn = [];
  const softRest = (e) => {
    if (!Array.isArray(e.points) || e.points.length < 2) return e;
    const points = trimSharedLead(e.points, softDrawn, 4);
    softDrawn.push(e.points);
    if (points === e.points) return e;
    return points.length < 2 ? null : { ...e, points, baseFrom: null };
  };
  const strokeKey = (e, batch, arrow) => {
    if (Array.isArray(e.points) && e.points.length) {
      return `${batch}:${arrow}:P${e.points.map(([x, y]) => `${Math.round(x)},${Math.round(y)}`).join(";")}`;
    }
    return `${batch}:${arrow}:${Math.round(e.x1)},${Math.round(e.y1)}>${Math.round(e.x2)},${Math.round(e.y2)}`;
  };
  const count = { quiet: 0, soft: 0, head: 0, live: 0, liveHead: 0, fail: 0, failHead: 0, port: 0 };
  L.edges.forEach((e, i) => {
    const { emphasis, batch, arrow } = classes[i];
    const sk = batch === "q" || batch === "s" ? strokeKey(e, batch, arrow) : null;
    if (batch === "q") {
      if (!seenStrokes.has(sk)) { seenStrokes.add(sk); quiet = curve(quiet, e, arrow, z); count.quiet++; }
    } else if (batch === "s") {
      if (!seenStrokes.has(sk)) {
        seenStrokes.add(sk);
        const rest = softRest(e);
        if (rest) { soft = curve(soft, rest, arrow, z); count.soft++; }
      }
    } else if (emphasis === "live") {
      liveStroke = curve(liveStroke, e, arrow, z); count.live++;
      const tri = arrow === "to" ? e.arrowTo : arrow === "from" ? e.arrowFrom : null;
      if (tri) { liveHead = heads(liveHead, e, arrow, z); count.liveHead++; }
    } else if (emphasis === "fail") {
      failStroke = curve(failStroke, e, arrow, z); count.fail++;
      const tri = arrow === "to" ? e.arrowTo : arrow === "from" ? e.arrowFrom : null;
      if (tri) { failHead = heads(failHead, e, arrow, z); count.failHead++; }
    }
    if (batch !== "x" && arrow !== "none") {
      const tri = arrow === "to" ? e.arrowTo : e.arrowFrom;
      const hk = tri ? `${arrow}:${Math.round(tri[0][0] * 2)}:${Math.round(tri[0][1] * 2)}` : null;
      if (hk && !seenHeads.has(hk)) {
        seenHeads.add(hk);
        head = heads(head, e, arrow, z);
        count.head++;
      }
    }
    for (const [isNode, x, y] of [[e.fromNode, e.x1, e.y1], [e.toNode, e.x2, e.y2]]) {
      if (!isNode) continue;
      const pk = `${Math.round(x * 2)}:${Math.round(y * 2)}`;
      if (seenPorts.has(pk)) continue;
      seenPorts.add(pk);
      const poly = hexagon(x * z, y * z, r * 0.85);
      portsFill = portsFill.add_polygon(poly, true);
      ports = ports.add_polygon(poly, true);
      count.port++;
    }
  });
  return {
    quiet: count.quiet ? quiet.build() : null,
    soft: count.soft ? soft.build() : null,
    head: count.head ? head.build() : null,
    liveStroke: count.live ? liveStroke.build() : null,
    liveHead: count.liveHead ? liveHead.build() : null,
    failStroke: count.fail ? failStroke.build() : null,
    failHead: count.failHead ? failHead.build() : null,
    portsFill: count.port ? portsFill.build() : null,
    ports: count.port ? ports.build() : null,
    edges: new Map(),
  };
}

function edgePaths(layer, e, z, { dash = null, arrow = "to", width }) {
  const key = `${e.id}|${dash ? dash.join(",") : "solid"}|${arrow}|${width}`;
  let hit = layer.edges.get(key);
  if (!hit) {
    let stroke = PathBuilder.stroke(width);
    if (dash) stroke = stroke.dash_array(dash);
    const tri = arrow === "to" ? e.arrowTo : arrow === "from" ? e.arrowFrom : null;
    hit = {
      stroke: curve(stroke, e, arrow, z).build(),
      head: tri ? PathBuilder.fill().add_polygon(tri.map(([x, y]) => [x * z, y * z]), true).build() : null,
    };
    layer.edges.set(key, hit);
  }
  return hit;
}

const paint = (path, color) => window.paint_path(path, color).absolute().inset_0();

function syncFreshData(L, graph) {
  const nData = new Map();
  for (const n of graph?.nodes ?? []) {
    if (n && typeof n.id === "string" && !nData.has(n.id)) nData.set(n.id, n.data);
  }
  for (const n of L.nodes) if (nData.has(n.id)) n.data = nData.get(n.id);
  const eData = new Map();
  for (const e of graph?.edges ?? []) {
    if (e && typeof e.id === "string" && !eData.has(e.id)) eData.set(e.id, e.data);
  }
  for (const e of L.edges) if (eData.has(e.id)) e.data = eData.get(e.id);
  const gData = new Map();
  for (const g of graph?.groups ?? []) {
    if (g && typeof g.id === "string" && !gData.has(g.id)) gData.set(g.id, g);
  }
  for (const g of L.groups) {
    const src = gData.get(g.id);
    if (src) {
      g.label = src.label ?? "";
      g.data = src.data;
    }
  }
  const lData = new Map();
  for (const l of graph?.lanes ?? []) {
    if (l && typeof l.id === "string" && !lData.has(l.id)) lData.set(l.id, l);
  }
  for (const l of L.lanes ?? []) {
    const src = lData.get(l.id);
    if (src) {
      l.label = src.label ?? "";
      l.data = src.data;
    }
  }
}

/**
 * One canvas per view, made in `init()` and kept on `this`. It keeps state and caches, never
 * elements. `render(cx, spec)` returns the viewport element:
 *   spec = { graph, options?, theme, node(n) → vm, edge(e) → vm, group?(g) → { label, meta? },
 *            dock?: [{ id, status, title, tag?, text? }], onOpen?(node, cx), onSelect?(id, cx),
 *            selectionLabels?: boolean, fallbackWidth?, fallbackHeight? }
 *   node vm = { shape?: "card"|"pill", eyebrow?, effort?, title, text?, metric?, icon?, phase?, badge?,
 *               status?: "idle"|"working"|"blocked"|"done"|"error"|"listening"|"none", tone?: "fail"|"need",
 *               segments?: ("done"|"live"|"fail"|"need"|"todo")[], dashed? }
 *   edge vm = { emphasis?: "quiet"|"soft"|"live"|"fail", arrow?: "to"|"from"|"none", label?, priority? }
 */
export function createFlowCanvas({ id = "flow", minZoom = 0.25, maxZoom = 1.75 } = {}) {
  const s = {
    selectedId: null, zoom: 1, panX: 0, panY: 0, vw: 0, vh: 0, userMoved: false, fitted: false,
    dockOpen: true, dockExpanded: false, lastDockCount: 0,
    geomKey: null, layout: null, layers: new Map(), grid: null, drag: null, zoomDrag: null, zoomDragged: false, wheel: 0, pinch: null, fallback: [860, 460],
  };
  const uiZoom = () => Number(settings()?.zoom) || 1;
  // Steps, wheel, pinch and fit land on .05; `fine` is the readout drag, which lands on .01.
  const clampZoom = (z, fine = false) => Math.min(maxZoom, Math.max(minZoom, fine ? Math.round(z * 100) / 100 : quantizeZoom(z)));
  const size = () => ({ vw: s.vw || s.fallback[0], vh: s.vh || s.fallback[1] });
  const apply = view => {
    const { vw, vh } = size();
    const v = s.layout ? clampPan(s.layout, view, vw, vh) : view;
    s.zoom = v.zoom;
    s.panX = Math.round(v.panX);
    s.panY = Math.round(v.panY);
  };
  const zoomTo = (next, px, py, fine = false) => {
    const { vw, vh } = size();
    const z = clampZoom(next, fine);
    if (z === s.zoom) return false;
    apply(zoomAt(s, z, px ?? vw / 2, py ?? vh / 2));
    s.userMoved = true;
    return true;
  };
  const step = dir => {
    const next = dir > 0 ? ZOOM_STEPS.find(v => v > s.zoom + 1e-6) : [...ZOOM_STEPS].reverse().find(v => v < s.zoom - 1e-6);
    return next !== undefined && zoomTo(next);
  };

  const api = {
    get selectedId() { return s.selectedId; },
    get zoom() { return s.zoom; },
    get layout() { return s.layout; },
    get dockOpen() { return s.dockOpen; },
    setDockOpen(open) { s.dockOpen = Boolean(open); },
    select(nodeId) { s.selectedId = nodeId ?? null; },
    selected() { return s.selectedId && s.layout ? s.layout.node(s.selectedId) : null; },
    fit() {
      if (!s.layout) return;
      const { vw, vh } = size();
      // Always fit and center across the full viewport regardless of the floating top-right dock.
      // layout.width already carries outer padding on both sides, so keep horizontal insets at 0
      // and allow zooming above 100% up to maxZoom when space allows.
      const insets = { top: 34, right: 0, bottom: 4, left: 0 };
      const v = fitView(s.layout, vw, vh, { min: minZoom, max: maxZoom, insets });
      s.zoom = v.zoom;
      s.panX = v.panX;
      s.panY = v.panY;
      s.userMoved = false;
      s.fitted = Boolean(s.vw);
    },
    centerOn(nodeId) {
      if (!s.layout) return;
      const { vw, vh } = size();
      const v = centerView(s.layout, nodeId, vw, vh, s.zoom);
      if (!v) return;
      apply({ zoom: s.zoom, ...v });
      s.userMoved = true;
    },
    dispose() {
      s.layers.clear();
      s.grid = null;
      s.layout = null;
      s.geomKey = null;
    },
    render(_cx, spec) {
      const ft = flowTheme(spec.theme);
      s.fallback = [spec.fallbackWidth ?? 860, spec.fallbackHeight ?? 460];
      const key = flowGeometryKey(spec.graph, spec.options);
      if (key !== s.geomKey) {
        const prev = s.layout;
        const prevStruct = prev ? `${prev.width}x${prev.height}|${prev.nodes.map(n => n.id).join(",")}` : null;
        s.geomKey = key;
        s.layout = layoutFlow(spec.graph, spec.options);
        const nextStruct = `${s.layout.width}x${s.layout.height}|${s.layout.nodes.map(n => n.id).join(",")}`;
        if (nextStruct !== prevStruct) {
          if (!s.userMoved) s.fitted = false;
          else apply({ zoom: s.zoom, panX: s.panX, panY: s.panY });
        }
        if (s.selectedId && !s.layout.node(s.selectedId)) s.selectedId = null;
      } else if (s.layout) {
        // Re-bind live node/edge/group payloads even when geometry is unchanged.
        syncFreshData(s.layout, spec.graph);
      }
      const L = s.layout;
      const dock = (spec.dock ?? []).filter(row => L.node(row.id));
      if (!s.fitted) api.fit();
      const z = s.zoom;
      const W = Math.ceil(L.width * z), H = Math.ceil(L.height * z);
      const vms = new Map(L.nodes.map(n => [n.id, spec.node(n) ?? { title: n.id }]));
      const evms = L.edges.map(e => spec.edge?.(e) ?? {});
      const classes = evms.map(vm => {
        const emphasis = vm.emphasis ?? "quiet";
        return { emphasis, arrow: vm.arrow ?? "to", batch: emphasis === "live" || emphasis === "fail" ? "x" : emphasis === "soft" ? "s" : "q" };
      });
      const layerKey = `${L.signature}|${z}|${classes.map(c => c.emphasis[0] + c.arrow[0]).join("")}`;
      let layer = s.layers.get(layerKey);
      if (!layer) {
        layer = buildLayer(L, z, classes);
        s.layers.set(layerKey, layer);
        while (s.layers.size > LAYER_CACHE) s.layers.delete(s.layers.keys().next().value);
      }
      const sel = s.selectedId && L.node(s.selectedId) ? s.selectedId : null;
      const near = sel ? neighborsOf(L, sel) : null;
      const stop = (_e, cx) => cx.stop_propagation();
      const goLive = (cx, nodeId) => {
        if (!L.node(nodeId)) return;
        s.selectedId = nodeId;
        api.centerOn(nodeId);
        spec.onSelect?.(nodeId, cx);
        cx.notify();
      };

      const world = div().absolute().left(-s.panX).top(-s.panY).w(W).h(H);
      for (const g of L.groups) {
        const gvm = spec.group?.(g) ?? { label: g.label };
        world.child(div().absolute().left(Math.round(g.x * z)).top(Math.round(g.y * z)).w(Math.round(g.w * z)).h(Math.round(g.h * z))
          .rounded(Math.round(16 * z)).border_1().border_color(ft.regionBorder).bg(ft.region)
          .child(h_flex().absolute().left(Math.round(16 * z)).top(Math.round(10 * z)).right(Math.round(16 * z)).gap(8).items_center().min_w(0)
            .child(div().flex_1().min_w(0).truncate().font_family(ft.mono).text_size(fsz(10, z)).text_color(ft.dim).child(gvm.label ?? ""))
            .when(Boolean(gvm.meta), el => el.child(div().flex_none().font_family(ft.mono).text_size(fsz(9.5, z)).text_color(ft.dim).child(gvm.meta)))));
      }

      // Pixel rects: a docked card shares a 1px seam with its tab; a framed lane (bundle or chain) only needs its outer rect.
      const lanePix = new Map();
      const nodePix = new Map();
      for (const l of L.lanes ?? []) {
        const lx = Math.round(l.x * z);
        const ly = Math.round(l.y * z);
        const lh = Math.round(l.h * z);
        const tabW = Math.max(12, Math.round(l.tabW * z));
        if (l.kind !== "dock") {
          lanePix.set(l.id, { x: lx, y: ly, tabW, w: Math.round(l.w * z), h: lh });
          continue;
        }
        const cw = Math.round(l.cols[0].w * z);
        nodePix.set(l.nodeIds[0], { x: lx + tabW - 1, y: ly, w: cw, h: Math.max(12, lh) });
        lanePix.set(l.id, { x: lx, y: ly, tabW, w: tabW - 1 + cw, h: lh });
      }

      // 1) Stacked background sheets BEFORE bundle frames and edge paths so outgoing wires sit on top of the 8px shadow.
      const stackOffsets = z >= 0.48 ? [8, 4] : [4];
      const pushStackSheets = (px, py, pw, ph, dashed, dimmed) => {
        for (const off of stackOffsets) {
          const dpx = Math.max(off === 8 ? 4 : 2, Math.round(off * z));
          world.child(div().absolute()
            .left(px + dpx).top(py + dpx).w(pw).h(ph)
            .rounded(Math.round(10 * z)).bg(ft.stackFill).border_1().border_color(ft.hair)
            .when(dashed, el => el.border_dashed())
            .when(dimmed, el => el.opacity(0.38)));
        }
      };
      for (const l of L.lanes ?? []) {
        const lvm = spec.lane?.(l) ?? { label: l.label ?? "", stack: l.stacked };
        const laneDimmed = Boolean(near && l.nodeIds.every(nid => !near.nodes.has(nid)));
        if (l.stacked || lvm.stack) {
          const lp = lanePix.get(l.id) ?? { x: Math.round(l.x * z), y: Math.round(l.y * z), w: Math.round(l.w * z), h: Math.round(l.h * z) };
          pushStackSheets(lp.x, lp.y, lp.w, lp.h, Boolean(lvm.stackDashed), laneDimmed);
        }
      }
      for (const n of L.nodes) {
        if (n.lane) continue;
        const vm = vms.get(n.id);
        if (!vm?.stack) continue;
        const dimmed = Boolean(near && !near.nodes.has(n.id));
        pushStackSheets(Math.round(n.x * z), Math.round(n.y * z), Math.round(n.w * z), Math.round(n.h * z), Boolean(vm.dashed), dimmed);
      }

      // 1b) Dashed frames of bundles and chains (start at tab right edge with t/r/b dashed borders only so nothing ever overlaps the solid tab;
      // preset fills with ft.well to mask stacked sheets behind the padding, live stays transparent).
      for (const l of L.lanes ?? []) {
        if (l.kind === "dock") continue;
        const lvm = spec.lane?.(l) ?? {};
        const laneDimmed = Boolean(near && l.nodeIds.every(nid => !near.nodes.has(nid)));
        const lp = lanePix.get(l.id) ?? { x: Math.round(l.x * z), y: Math.round(l.y * z), tabW: Math.max(12, Math.round(l.tabW * z)), w: Math.round(l.w * z), h: Math.round(l.h * z) };
        const fx = lp.x + lp.tabW - 1;
        const fw = Math.max(12, lp.w - lp.tabW + 1);
        world.child(div().absolute()
          .left(fx).top(lp.y).w(fw).h(lp.h)
          .rounded_r(Math.round(10 * z)).border_t(1).border_r(1).border_b(1).border_color(ft.hair).border_dashed()
          .when(Boolean(lvm.fillBg), el => el.bg(ft.well))
          .when(laneDimmed, el => el.opacity(0.38)));
      }

      // 2) Batched edge paths & selection highlights.
      const batchOpacity = sel ? 0.4 : 1;
      for (const path of [layer.quiet, layer.soft, layer.head]) {
        if (path) world.child(paint(path, ft.edge).opacity(batchOpacity));
      }
      if (layer.liveStroke || layer.liveHead) {
        const liveWrap = div().absolute().inset_0().opacity(sel ? 0.45 : 1)
          .when(Boolean(layer.liveStroke), el => el.child(paint(layer.liveStroke, ft.workingStroke)))
          .when(Boolean(layer.liveHead), el => el.child(paint(layer.liveHead, ft.workingStroke)));
        world.child(!sel ? liveWrap.loop("opacity", { from: 0.55, to: 1, period: 1400 }) : liveWrap);
      }
      if (layer.failStroke || layer.failHead) {
        world.child(div().absolute().inset_0().opacity(sel ? 0.45 : 1)
          .when(Boolean(layer.failStroke), el => el.child(paint(layer.failStroke, ft.failStroke)))
          .when(Boolean(layer.failHead), el => el.child(paint(layer.failHead, ft.failStroke))));
      }
      if (near) {
        L.edges.forEach((e, i) => {
          if (!near.edges.has(e.id)) return;
          const c = classes[i];
          const isLive = c.emphasis === "live", isFail = c.emphasis === "fail";
          const color = isLive ? ft.workingStroke : isFail ? ft.failStroke : ft.muted;
          const width = c.batch === "x" ? Math.max(1.25, 1.75 * Math.min(1, z + 0.15)) : 1.5;
          const dash = isFail ? [5, 4] : c.batch === "s" ? [2, 5] : null;
          const hit = edgePaths(layer, e, z, { dash, arrow: c.arrow, width });
          world.child(paint(hit.stroke, color));
          if (hit.head) world.child(paint(hit.head, color));
        });
      }

      // 3) Lane/bundle left tabs (drawn over bundle left edge so tab right border becomes the clean solid divider).
      for (const l of L.lanes ?? []) {
        const lvm = spec.lane?.(l) ?? { label: l.label ?? "" };
        const laneDimmed = Boolean(near && l.nodeIds.every(nid => !near.nodes.has(nid)));
        const lp = lanePix.get(l.id) ?? { x: Math.round(l.x * z), y: Math.round(l.y * z), tabW: Math.round(l.tabW * z), h: Math.round(l.h * z) };
        const tab = div().absolute()
          .left(lp.x).top(lp.y).w(lp.tabW).h(lp.h)
          .rounded_l(Math.round(10 * z)).bg(ft.card).border_1().border_color(ft.hair)
          .when(l.kind === "dock" && Boolean(lvm.stackDashed), el => el.border_dashed())
          .flex().items_center().justify_center().overflow_hidden()
          .when(laneDimmed, el => el.opacity(0.38));
        if (z >= 0.55 && lvm.label) {
          tab.child(div().font_family(ft.mono).text_size(Math.max(8, fsz(9.5, z))).text_color(ft.dim).child(lvm.label));
        }
        world.child(tab);
      }

      // 4) Nodes in paint order: neutral/vacant/slot first, then stateful (working/blocked/fail), then selected last
      // so status and selection borders always win cleanly across 1px docked seams.
      const paintTier = n => {
        if (sel === n.id) return 2;
        const vm = vms.get(n.id);
        const st = vm?.status ?? "idle";
        if (st === "working" || st === "blocked" || st === "error" || vm?.tone === "fail" || vm?.tone === "need") return 1;
        return 0;
      };
      const orderedNodes = [...L.nodes].sort((a, b) => paintTier(a) - paintTier(b));
      for (const n of orderedNodes) {
        const vm = vms.get(n.id);
        if (vm?.shape === "slot" && z < 0.48) continue;
        world.child(renderNode(n, vm, ft, z, sel, near, spec, nodePix.get(n.id)));
      }
      if (layer.portsFill) world.child(paint(layer.portsFill, ft.card).opacity(batchOpacity));
      if (layer.ports) world.child(paint(layer.ports, ft.edge).opacity(batchOpacity));

      const pills = [];
      L.edges.forEach((e, i) => {
        if (e.data?.noPill) return;
        const vm = evms[i], c = classes[i];
        if (!vm.label) return;
        const neighbor = near?.edges.has(e.id);
        if (c.batch !== "x" && !(spec.selectionLabels && neighbor)) return;
        const color = c.emphasis === "fail" ? ft.failStroke : c.emphasis === "live" ? ft.workingStroke : ft.muted;
        const targetId = c.arrow === "from" ? e.from : e.to;
        pills.push({ e, vm, color, targetId, rank: vm.priority ?? (c.emphasis === "fail" ? 0 : c.emphasis === "live" ? 2 : 4), i });
      });
      pills.sort((a, b) => a.rank - b.rank || a.i - b.i);
      const placedPills = [];
      for (const pill of pills.slice(0, MAX_PILLS)) {
        const r = placeLabel(L, pill.e, pill.vm.label, { avoid: placedPills });
        placedPills.push(r);
        world.child(Button.new(`${id}-pill-${pill.e.id}`).flex().absolute().left(Math.round(r.x * z)).top(Math.round(r.y * z)).h(Math.round(r.h * z))
          .px(Math.round(6 * z)).gap(Math.round(4 * z)).items_center().rounded(Math.round(9 * z))
          .bg(ft.card).border_1().border_color(pill.color).cursor_pointer().hover(st => st.bg(ft.hover))
          .on_mouse_down("left", stop)
          .on_click((_e, cx) => goLive(cx, pill.targetId))
          .child(div().size(Math.max(3, Math.round(5 * z))).flex_none().rounded(3).bg(pill.color))
          .child(div().whitespace_nowrap().text_size(fsz(10, z)).font_semibold().text_color(ft.ink).child(pill.vm.label)));
      }

      const { vw, vh } = size();
      const cols = Math.ceil(vw / GRID) + 2, rows = Math.ceil(vh / GRID) + 2;
      const gridKey = `${cols}x${rows}`;
      if (s.grid?.key !== gridKey) {
        // Dots as one dashed stroke per row; each row is a whole number of periods, so the dash
        // phase lines up whether or not it carries across subpaths.
        let pb = PathBuilder.stroke(1.5).dash_array([1.5, GRID - 1.5]);
        for (let r = 0; r < rows; r++) pb = pb.move_to(0, r * GRID + GRID / 2).line_to(cols * GRID, r * GRID + GRID / 2);
        s.grid = { key: gridKey, path: pb.build() };
      }
      const mod = v => ((v % GRID) + GRID) % GRID;
      const chromeBtn = (bid, label, onClick, { w = 22, mono = false, disabled = false, tip = null, onDown = stop, scrub = false } = {}) => {
        const btn = Button.new(`${id}-${bid}`).flex().h(22).w(w).flex_none().items_center().justify_center().rounded(6)
          .text_size(mono ? 10.5 : 12).text_color(disabled ? ft.dim : ft.ink).when(mono, el => el.font_family(ft.mono))
          .on_mouse_down("left", onDown)
          .when(!disabled, el => (scrub ? el.cursor_ns_resize() : el.cursor_pointer()).hover(st => st.bg(ft.hover)).on_click(onClick))
          .child(label);
        return tip ? btn.tooltip(tip) : btn;
      };
      const controls = h_flex().absolute().left(12).top(12).h(28).px(4).gap(2).items_center().rounded(9)
        .bg(ft.card).border_1().border_color(ft.hair).shadow_sm()
        .on_mouse_down("left", stop)
        .child(chromeBtn("zoom-out", "−", (_e, cx) => { if (step(-1)) cx.notify(); }, { disabled: z <= minZoom }))
        .child(chromeBtn("zoom-reset", `${Math.round(z * 100)}%`, (_e, cx) => {
          if (s.zoomDragged) return;
          if (sel) {
            s.zoom = clampZoom(1);
            api.centerOn(sel);
            cx.notify();
          } else if (zoomTo(1)) cx.notify();
        }, {
          w: 40, mono: true, scrub: true,
          tip: sel ? "클릭: 선택 노드를 100%로 중앙 배치 · 위아래 드래그: 1%씩" : "클릭: 100% · 위아래 드래그: 1%씩",
          // Press and drag the readout: up zooms in, down zooms out, 1% per 3px about the viewport center.
          onDown: (e, cx) => {
            cx.stop_propagation();
            s.zoomDrag = { y: e.position.y, zoom: s.zoom };
            s.zoomDragged = false;
            cx.notify();
          },
        }))
        .child(chromeBtn("zoom-in", "+", (_e, cx) => { if (step(1)) cx.notify(); }, { disabled: z >= maxZoom }))
        .child(div().w(1).h(14).mx(2).bg(ft.hair))
        .child(chromeBtn("fit", "⤢", (_e, cx) => { api.fit(); cx.notify(); }, { tip: "전체 맞춤" }))
        .when(dock.length > 0, el => el.child(chromeBtn("live", "◎", (_e, cx) => {
          const cur = dock.findIndex(r => r.id === s.selectedId);
          goLive(cx, dock[(cur + 1) % dock.length].id);
        }, { tip: "다음 활성/주의 노드로 순환 이동" })))
        .when(Boolean(s.zoomDrag), el => el
          .on_window_mouse_move((e, cx) => {
            const d = s.zoomDrag;
            if (!d) return;
            if (e.pressed_button !== "left") {
              s.zoomDrag = null;
              cx.notify();
              return;
            }
            const steps = Math.trunc((d.y - e.position.y) / uiZoom() / 3);
            if (!steps && !s.zoomDragged) return;
            s.zoomDragged = true;
            if (zoomTo(d.zoom + steps / 100, undefined, undefined, true)) cx.notify();
          })
          .on_window_mouse_up("left", (_e, cx) => {
            s.zoomDrag = null;
            cx.notify();
          }));

      const viewport = div().id(`${id}-viewport`).relative().flex_1().min_h(0).w_full().overflow_hidden()
        .rounded(10).bg(ft.well).border_1().border_color(ft.hair)
        .when(Boolean(s.drag?.moved), el => el.cursor_grabbing())
        .when(!s.drag?.moved, el => el.cursor_grab())
        .when(Boolean(s.zoomDrag), el => el.cursor_ns_resize())
        .on_size_change((sz, cx) => {
          const k = uiZoom();
          const w = Math.round(sz.width / k), h = Math.round(sz.height / k);
          if (w === s.vw && h === s.vh) return;
          s.vw = w;
          s.vh = h;
          if (!s.userMoved) s.fitted = false;
          cx.notify();
        })
        .on_scroll_wheel((e, cx) => {
          cx.stop_propagation();
          const k = uiZoom();
          if (e.modifiers?.platform || e.modifiers?.control) {
            s.wheel += e.delta.y / k;
            let changed = false;
            const at = e.local_position;
            while (Math.abs(s.wheel) >= 40) {
              const dir = Math.sign(s.wheel);
              s.wheel -= dir * 40;
              const next = dir > 0 ? ZOOM_STEPS.find(v => v > s.zoom + 1e-6) : [...ZOOM_STEPS].reverse().find(v => v < s.zoom - 1e-6);
              if (next !== undefined) changed = zoomTo(next, at ? at.x / k : undefined, at ? at.y / k : undefined) || changed;
            }
            if (changed) cx.notify();
            return;
          }
          apply({ zoom: s.zoom, panX: s.panX - e.delta.x / k, panY: s.panY - e.delta.y / k });
          s.userMoved = true;
          cx.notify();
        })
        .on_pinch((e, cx) => {
          cx.stop_propagation();
          const k = uiZoom();
          if (e.touch_phase === "started" || !s.pinch) s.pinch = s.zoom;
          s.pinch = Math.min(maxZoom, Math.max(minZoom, s.pinch * (1 + e.delta)));
          const at = e.local_position;
          if (zoomTo(s.pinch, at ? at.x / k : undefined, at ? at.y / k : undefined)) cx.notify();
          if (e.touch_phase === "ended" || e.touch_phase === "cancelled") s.pinch = null;
        })
        .on_mouse_down("left", (e, cx) => {
          cx.stop_propagation();
          spec.onCanvasClick?.(cx);
          s.drag = { x: e.position.x, y: e.position.y, panX: s.panX, panY: s.panY, moved: false };
          cx.notify();
        })
        .when(Boolean(s.drag), el => el
          .on_window_mouse_move((e, cx) => {
            const d = s.drag;
            if (!d) return;
            if (e.pressed_button !== "left") {
              s.drag = null;
              cx.notify();
              return;
            }
            const k = uiZoom();
            const dx = (e.position.x - d.x) / k, dy = (e.position.y - d.y) / k;
            if (!d.moved && Math.hypot(dx, dy) < 3) return;
            d.moved = true;
            apply({ zoom: s.zoom, panX: d.panX - dx, panY: d.panY - dy });
            s.userMoved = true;
            cx.notify();
          })
          .on_window_mouse_up("left", (_e, cx) => {
            const d = s.drag;
            s.drag = null;
            if (d && !d.moved && s.selectedId) {
              s.selectedId = null;
              spec.onSelect?.(null, cx);
            }
            cx.notify();
          }))
        .child(div().absolute().left(-mod(s.panX)).top(-mod(s.panY)).w(cols * GRID).h(rows * GRID)
          .child(paint(s.grid.path, ft.gridDot)))
        .child(world)
        .child(controls)
        .when(dock.length > 0, el => el.child(renderDock(id, dock, ft, spec, goLive, stop)));
      return viewport;
    },
  };

  function renderNode(n, vm, ft, z, sel, near, spec, pix = null) {
    const status = vm.status ?? "idle";
    const selected = sel === n.id;
    const dimmed = Boolean(near && !near.nodes.has(n.id));
    const px = pix ? pix.x : Math.round(n.x * z);
    const py = pix ? pix.y : Math.round(n.y * z);
    const pw = pix ? pix.w : Math.round(n.w * z);
    const ph = pix ? pix.h : Math.round(n.h * z);
    if (vm.shape === "slot") {
      const slotEl = Button.new(`${id}-node-${n.id}`).absolute().left(px).top(py).w(pw).h(ph)
        .flex().items_center().gap(Math.round(6 * z))
        .px(Math.round(8 * z)).overflow_hidden().rounded(Math.round(6 * z))
        .bg(ft.region).border(selected ? 1.5 : 1).border_color(selected ? ft.ink : ft.hair).border_dashed()
        .when(dimmed, b => b.opacity(0.38))
        .cursor_pointer()
        .when(!selected, b => b.hover(st => st.border_color(ft.hairStrong)))
        .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
        .on_click((e, cx) => {
          if (e.click_count >= 2) return;
          s.selectedId = s.selectedId === n.id ? null : n.id;
          spec.onSelect?.(s.selectedId, cx);
          cx.notify();
        });
      if (z >= 0.6) {
        slotEl.child(div().flex_1().min_w(0).truncate().font_family(ft.mono)
          .text_size(Math.max(8, fsz(9.5, z))).text_color(selected ? ft.muted : ft.faint).child(vm.title ?? n.id));
        if (vm.metric) {
          slotEl.child(div().flex_none().font_family(ft.mono)
            .text_size(Math.max(8, fsz(9, z))).text_color(ft.faint).child(vm.metric));
        }
      }
      return slotEl;
    }
    let fill = ft.card, border = ft.hair, bw = 1, accentBar = null;
    if (!vm.vacant) {
      if (status === "blocked" || vm.tone === "need") {
        fill = ft.needFill; border = ft.blockedStroke; bw = 1.5; accentBar = ft.blockedStroke;
      } else if (status === "error" || vm.tone === "fail") {
        fill = ft.failFill; border = ft.failStroke; bw = 1.5; accentBar = ft.failStroke;
      } else if (status === "working") {
        fill = ft.liveFill; border = ft.workingStroke; bw = 1.5; accentBar = ft.workingStroke;
      }
    }
    const neutral = border === ft.hair;
    if (selected) { border = ft.ink; bw = 1.5; }
    const pill = vm.shape === "pill";
    const k = Math.max(0.75, Math.min(1.25, z));
    const radius = Math.round((pill ? Math.min(n.h / 2, n.h > 40 ? 12 : 16) : 10) * z);
    // A card docked onto its lane tab keeps a square left edge.
    const applyCorners = b => (n.dockLeft ? b.rounded_r(radius) : b.rounded(radius));
    const el = applyCorners(Button.new(`${id}-node-${n.id}`).absolute().left(px).top(py).w(pw).h(ph).flex().overflow_hidden())
      .bg(fill).border(bw).border_color(border).when(Boolean(vm.dashed || vm.vacant), b => b.border_dashed())
      .when(dimmed, b => b.opacity(0.38))
      .cursor_pointer()
      .when(neutral && !selected, b => b.hover(st => st.border_color(ft.hairStrong)))
      .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
      .on_click((e, cx) => {
        if (e.click_count >= 2) {
          if (vm.vacant) return;
          s.selectedId = n.id;
          spec.onSelect?.(n.id, cx);
          spec.onOpen?.(n, cx);
        } else {
          s.selectedId = s.selectedId === n.id ? null : n.id;
          spec.onSelect?.(s.selectedId, cx);
        }
        cx.notify();
      });
    // Keep live/blocked/fail accent visible via an inner left stripe when outer border shows selection.
    if (selected && accentBar && !pill) {
      el.child(div().absolute().left_0().top_0().bottom_0().w(3).bg(accentBar));
    }
    const titleColor = vm.vacant ? ft.faint : vm.dashed ? ft.muted : ft.ink;
    const subColor = vm.vacant ? ft.faint : status === "working" ? ft.muted : ft.dim;
    const eyeColor = vm.vacant ? ft.faint : ft.dim;
    const titleSize = Math.max(9.5, fsz(13, z));
    if (pill) {
      return el.items_center().justify_center().gap(Math.round(6 * z)).px(Math.round(10 * z))
        .when(Boolean(vm.icon), b => b.child(renderIcon(vm.icon, Math.round(12 * k), ft.ink)))
        .child(flowGlyph(ft, status, k))
        .child(v_flex().flex_1().min_w(0).gap(1)
          .child(h_flex().w_full().min_w(0).gap(4).items_center()
            .child(div().truncate().text_size(Math.max(9.5, fsz(12, z))).font_semibold().text_color(titleColor).child(vm.title ?? n.id))
            .when(Boolean(vm.effort) && z >= 0.6, b => b.child(div().flex_none().font_family(ft.mono).text_size(Math.max(8, fsz(8.5, z))).text_color(ft.muted).child(vm.effort))))
          .when(Boolean(vm.eyebrow) && z >= 0.6, b => b.child(div().truncate().font_family(ft.mono).text_size(Math.max(8, fsz(8.5, z))).text_color(ft.dim).child(vm.eyebrow)))
          .when(Boolean(vm.text) && z >= 0.7, b => b.child(div().truncate().text_size(Math.max(8.5, fsz(9.5, z))).text_color(ft.muted).child(vm.text))))
        .when(Boolean(vm.badge), b => b.child(div().flex_none().px(Math.round(5 * z)).rounded(6).bg(ft.blocked).border_1().border_color(ft.blockedStroke)
          .text_size(fsz(10, z)).font_semibold().text_color(ft.on(ft.blocked)).child(vm.badge)));
    }
    const full = z >= 0.7, mid = z >= 0.48;
    const segs = vm.segments ?? [];
    const segColor = kind => ({ done: ft.dim, live: ft.workingStroke, fail: ft.failStroke, need: ft.blockedStroke }[kind] ?? ft.hair);
    const progress = () => {
      const bar = h_flex().w_full().h(3).gap(3).flex_none();
      if (segs.length <= 6) return bar.children(segs.map(kind => div().flex_1().h(3).rounded(2).bg(segColor(kind))));
      const avail = Math.max(1, Math.round((n.w - 24) * z));
      const kinds = ["done", "live", "fail", "need", "todo"].map(kind => [kind, segs.filter(x => x === kind).length]).filter(([, c]) => c > 0);
      return bar.gap(1).children(kinds.map(([kind, c]) => div().w(Math.max(2, Math.round((avail * c) / segs.length) - 1)).h(3).rounded(2).bg(segColor(kind))));
    };
    const body = v_flex().size_full().min_w(0).justify_start().px(Math.round(10 * z))
      .when(full, b => b.pt(Math.round(7 * z)).pb(Math.round(5 * z)))
      .when(!full, b => b.py(Math.round(7 * z)))
      .gap(Math.round(4 * z));
    const eyeSize = Math.max(8, fsz(8.5, z));
    const eyebrowRow = () => h_flex().w_full().min_w(0).gap(Math.round(4 * z)).items_center()
      .when(Boolean(vm.icon), b => b.child(renderIcon(vm.icon, Math.round(10 * k), ft.muted)))
      .child(div().flex_1().min_w(0).truncate().font_family(ft.mono).text_size(eyeSize).text_color(eyeColor).child(vm.eyebrow ?? ""))
      .when(Boolean(vm.address), b => b.child(div().flex_none().font_family(ft.mono).text_size(eyeSize).text_color(ft.dim).child(vm.address)))
      .when(Boolean(vm.effort), b => b.child(div().flex_none().font_family(ft.mono).text_size(eyeSize).text_color(ft.muted).child(vm.effort)))
      .when(Boolean(vm.phase) && full, b => b.child(div().flex_none().text_size(Math.max(8, fsz(8.5, z))).font_semibold().text_color(ft.ink).child(vm.phase)))
      .child(flowGlyph(ft, status, k));

    if (full) {
      body.child(eyebrowRow());
      body.child(h_flex().w_full().min_w(0).gap(Math.round(5 * z)).items_center()
        .child(div().flex_1().min_w(0).truncate().text_size(Math.max(9.5, fsz(12.5, z))).font_semibold().text_color(titleColor).child(vm.title ?? n.id))
        .when(Boolean(vm.worktree), b => b.child(div().flex_none().max_w(Math.round(84 * z)).truncate().font_family(ft.mono)
          .text_size(Math.max(8, fsz(8.5, z))).text_color(ft.muted).child(`⎇ ${vm.worktree}`)))
        .when(Boolean(vm.metric), b => b.child(div().flex_none().font_family(ft.mono).text_size(Math.max(8, fsz(8.5, z)))
          .text_color(status === "working" || status === "blocked" || vm.tone === "fail" || vm.tone === "need" ? ft.ink : ft.dim).child(vm.metric))));
      if (vm.text) {
        const lh = Math.max(10, Math.round(13 * z));
        const maxLines = segs.length ? 2 : 3;
        body.child(div().w_full().min_w(0).whitespace_normal().overflow_hidden()
          .text_size(Math.max(8.5, fsz(10, z))).line_height(`${lh}px`).max_h(lh * maxLines)
          .text_color(subColor).child(vm.text));
      }
      if (segs.length) body.child(progress().mt_auto());
    } else if (mid) {
      body.child(eyebrowRow());
      body.child(h_flex().w_full().min_w(0).gap(Math.round(5 * z)).items_center()
        .child(div().flex_1().min_w(0).truncate().text_size(titleSize).font_semibold().text_color(titleColor).child(vm.title ?? n.id))
        .when(Boolean(vm.metric), b => b.child(div().flex_none().font_family(ft.mono).text_size(Math.max(8, fsz(8.5, z))).text_color(ft.dim).child(vm.metric))));
      if (vm.vacant && vm.text) {
        body.child(div().w_full().min_w(0).truncate().text_size(Math.max(8, fsz(9.5, z))).text_color(subColor).child(vm.text));
      }
      if (segs.length) body.child(progress().mt_auto());
    } else {
      body.justify_center().gap(Math.round(4 * z))
        .child(h_flex().w_full().min_w(0).gap(Math.round(5 * z)).items_center()
          .child(div().flex_1().min_w(0).truncate().text_size(titleSize).font_semibold().text_color(titleColor).child(vm.title ?? n.id))
          .child(flowGlyph(ft, status, k)))
        .when(segs.length > 0, b => b.child(progress()));
    }
    return el.child(body);
  }

  function renderDock(cid, rows, ft, spec, goLive, stop) {
    const topStatus = rows.find(r => r.status === "blocked" || r.status === "error")?.status ?? rows[0]?.status ?? "working";
    const dockLabel = `활성 ${rows.length}`;
    if (!s.dockOpen) {
      const pillBorder = topStatus === "blocked" ? ft.blockedStroke : topStatus === "error" ? ft.failStroke : ft.hair;
      return Button.new(`${cid}-dock-open`).absolute().right(12).top(12).h(28).px(9).gap(6)
        .flex().items_center().rounded(9).bg(ft.card).border_1().border_color(pillBorder).shadow_sm()
        .cursor_pointer().hover(st => st.bg(ft.hover))
        .tooltip("플로팅 열기")
        .on_mouse_down("left", stop)
        .on_click((_e, cx) => { s.dockOpen = true; cx.notify(); })
        .child(flowGlyph(ft, topStatus, 0.85))
        .child(div().text_size(11).font_semibold().text_color(ft.ink).child(dockLabel))
        .child(div().text_size(10).text_color(ft.dim).child("▾"));
    }
    const cap = s.dockExpanded ? rows.length : (size().vw < 780 ? 2 : 4);
    const shown = rows.slice(0, cap);
    return v_flex().id(`${cid}-dock-panel`).absolute().right(12).top(12).w(252).p(5).gap(2).rounded(9)
      .bg(ft.card).border_1().border_color(ft.hair).shadow_sm()
      .on_mouse_down("left", stop)
      .child(Button.new(`${cid}-dock-close`).flex().w_full().min_w(0).h(22).px(6).gap(6).items_center().rounded(6)
        .cursor_pointer().hover(st => st.bg(ft.hover))
        .tooltip("플로팅 닫기")
        .on_mouse_down("left", stop)
        .on_click((_e, cx) => { s.dockOpen = false; cx.notify(); })
        .child(flowGlyph(ft, topStatus, 0.8))
        .child(div().flex_1().min_w(0).truncate().text_size(10.5).font_semibold().text_color(ft.muted).child(dockLabel))
        .child(div().flex_none().text_size(10.5).text_color(ft.dim).child("✕")))
      .child(div().w_full().h(1).bg(ft.hair))
      .children(shown.map(row => h_flex().w_full().min_w(0).gap(4).items_center()
        .child(Button.new(`${cid}-dock-${row.id}`).flex().flex_1().min_w(0).px(6).py(4).rounded(6)
          .cursor_pointer().hover(st => st.bg(ft.hover)).on_mouse_down("left", stop)
          .on_click((_e, cx) => goLive(cx, row.id))
          .child(v_flex().w_full().min_w(0).gap(2)
            .child(h_flex().w_full().min_w(0).gap(6).items_center()
              .child(flowGlyph(ft, row.status, 0.85))
              .child(div().flex_1().min_w(0).truncate().text_size(11.5).font_semibold().text_color(ft.ink).child(row.title))
              .when(Boolean(row.tag), b => b.child(div().flex_none().font_family(ft.mono).text_size(9.5).text_color(ft.dim).child(row.tag))))
            .when(Boolean(row.text), b => b.child(div().w_full().min_w(0).pl(18).truncate().text_size(10.5).text_color(ft.muted).child(row.text)))))
        .child(Button.new(`${cid}-dock-open-${row.id}`).flex().flex_none().size(24).items_center().justify_center().rounded(6)
          .text_size(11).text_color(ft.muted).cursor_pointer().hover(st => st.bg(ft.hover).text_color(ft.ink))
          .on_mouse_down("left", stop)
          .on_click((_e, cx) => { const node = s.layout?.node(row.id); if (node) spec.onOpen?.(node, cx); })
          .child("↗"))))
      .when(rows.length > (size().vw < 780 ? 2 : 4), el => el.child(Button.new(`${cid}-dock-more`).flex().w_full().h(20).px(8).items_center().rounded(5)
        .text_size(10.5).text_color(ft.dim).cursor_pointer().hover(st => st.bg(ft.hover).text_color(ft.ink))
        .on_mouse_down("left", stop)
        .on_click((_e, cx) => { s.dockExpanded = !s.dockExpanded; cx.notify(); })
        .child(s.dockExpanded ? "접기 ▴" : `+${rows.length - shown.length} 더 보기 ▾`)));
  }

  return api;
}
