// Pure flow-diagram geometry and view math, shared by Herdr mods. No GPUI or Herdr imports, so
// Node tests load it as-is. `just herdr-mods` copies it next to each mod's main.js.

/** @typedef {{ id: string, w?: number, h?: number, group?: string,
 *    band?: number,        // 0 = rank columns (default), 1+ = rows below
 *    rank?: number,        // lower bound for the column
 *    alignTo?: string[],   // band >= 1: center under these nodes
 *    lane?: string,        // band 0: dock members into one shared-tab lane (2D columns)
 *    laneCol?: number,     // horizontal stage inside the lane (same col stacks vertically = parallel)
 *    stack?: boolean,      // reserve offset for stacked duplicate sheets behind the card/lane
 *    attachBelow?: string, // band 0: attach directly beneath a node id or lane id
 *    data?: any }} FlowNode            // data passes through and never reaches the signature
 *  @typedef {{ id: string, from: string, to: string,   // endpoints are node ids or group ids
 *    route?: "auto"|"h"|"v"|"rail"|"gutter", rank?: boolean, // rank:false = ignored by column ranking
 *    label?: string, data?: any }} FlowEdge
 *  @typedef {{ id: string, label?: string, kind?: "dock"|"bundle", stack?: boolean, stackDashed?: boolean, data?: any }} FlowLane
 *  @typedef {{ id: string, label?: string, data?: any }} FlowGroup */

export const FLOW_DEFAULTS = {
  pad: 20, colGap: 44, rowGap: 12, laneGap: 10, laneTabW: 30, bundlePad: 8, bundleGap: 8, chainGap: 32, stackOffset: 8, railGap: 14,
  bandGap: 28, groupGap: 16, groupPadX: 16, groupPadTop: 32, groupPadBottom: 16,
  nodeW: 208, nodeH: 68, maxPerColumn: 3, portGap: 14, arrow: 6,
};

const SUBCOLUMN_GAP = 12;
const BAND_MIN_GAP = 12;
const ARROW_GAP = 4;
const ARROW_HALF = 3.1;
const DETOUR = 40;
// Height a chain reserves under its cards for arrows that skip a stage.
const CHAIN_BYPASS = 20;

function fnv(text) {
  let h = 0x811c9dc5;
  for (let i = 0; i < text.length; i++) {
    h ^= text.charCodeAt(i);
    h = Math.imul(h, 0x01000193);
  }
  return (h >>> 0).toString(36);
}

const wide = c => (c >= 0x1100 && c <= 0x115f) || (c >= 0x2e80 && c <= 0xa4cf) || (c >= 0xac00 && c <= 0xd7a3)
  || (c >= 0xf900 && c <= 0xfaff) || (c >= 0xfe30 && c <= 0xfe4f) || (c >= 0xff00 && c <= 0xff60)
  || (c >= 0xffe0 && c <= 0xffe6) || c >= 0x1f300;

/** Rough rendered width: ASCII and symbols .58em, CJK and emoji 1em. */
export function estimateTextWidth(text, px) {
  let em = 0;
  for (const ch of String(text ?? "")) em += wide(ch.codePointAt(0)) ? 1 : 0.58;
  return em * px;
}

function normOptions(options = {}) {
  const o = { ...FLOW_DEFAULTS, ...(options && typeof options === "object" ? options : {}) };
  const pos = (v, fb, min = 1) => (Number.isFinite(Number(v)) && Number(v) >= min ? Number(v) : fb);
  return {
    pad: pos(o.pad, FLOW_DEFAULTS.pad, 0),
    colGap: pos(o.colGap, FLOW_DEFAULTS.colGap, 4),
    rowGap: pos(o.rowGap, FLOW_DEFAULTS.rowGap, 4),
    laneGap: pos(o.laneGap, FLOW_DEFAULTS.laneGap, 4),
    laneTabW: pos(o.laneTabW, FLOW_DEFAULTS.laneTabW, 12),
    bundlePad: pos(o.bundlePad, FLOW_DEFAULTS.bundlePad, 2),
    bundleGap: pos(o.bundleGap, FLOW_DEFAULTS.bundleGap, 2),
    chainGap: pos(o.chainGap, FLOW_DEFAULTS.chainGap, 16),
    stackOffset: pos(o.stackOffset, FLOW_DEFAULTS.stackOffset, 0),
    railGap: pos(o.railGap, FLOW_DEFAULTS.railGap, 6),
    bandGap: pos(o.bandGap, FLOW_DEFAULTS.bandGap, 8),
    groupGap: pos(o.groupGap, FLOW_DEFAULTS.groupGap, 8),
    groupPadX: pos(o.groupPadX, FLOW_DEFAULTS.groupPadX, 4),
    groupPadTop: pos(o.groupPadTop, FLOW_DEFAULTS.groupPadTop, 12),
    groupPadBottom: pos(o.groupPadBottom, FLOW_DEFAULTS.groupPadBottom, 4),
    nodeW: pos(o.nodeW, FLOW_DEFAULTS.nodeW, 24),
    nodeH: pos(o.nodeH, FLOW_DEFAULTS.nodeH, 20),
    maxPerColumn: Math.max(1, Math.floor(pos(o.maxPerColumn, FLOW_DEFAULTS.maxPerColumn, 1))),
    portGap: pos(o.portGap, FLOW_DEFAULTS.portGap, 2),
    arrow: pos(o.arrow, FLOW_DEFAULTS.arrow, 1),
  };
}

/** Memo key over everything that moves geometry. Labels and data are left out on purpose. */
export function flowGeometryKey(graph, options = {}) {
  const parts = [];
  for (const n of graph?.nodes ?? []) {
    const align = Array.isArray(n?.alignTo) ? n.alignTo.join("\u0002") : "";
    parts.push(`n${n?.id}\u0001${n?.w ?? ""}\u0001${n?.h ?? ""}\u0001${n?.group ?? ""}\u0001${n?.band ?? 0}\u0001${n?.rank ?? ""}\u0001${align}\u0001${n?.lane ?? ""}\u0001${n?.laneCol ?? ""}\u0001${n?.stack ? 1 : 0}\u0001${n?.attachBelow ?? ""}`);
  }
  for (const e of graph?.edges ?? []) {
    parts.push(`e${e?.id}\u0001${e?.from}\u0001${e?.to}\u0001${e?.route ?? ""}\u0001${e?.rank === false ? 0 : 1}`);
  }
  for (const g of graph?.groups ?? []) parts.push(`g${g?.id}`);
  for (const l of graph?.lanes ?? []) parts.push(`l${l?.id}\u0001${l?.kind ?? ""}\u0001${l?.stack ? 1 : 0}`);
  parts.push(JSON.stringify(normOptions(options)));
  const text = parts.join("\n");
  return `${text.length}:${fnv(text)}`;
}

function layoutGroup(list, edges, byId, o, laneMeta) {
  if (!list.length) return { w: 0, h: 0, empty: true, lanes: [] };
  const band0All = list.filter(n => n.band === 0);
  const primary = [];
  const attachedPending = [];
  for (const n of band0All) {
    if (n.attachBelow) attachedPending.push(n);
    else primary.push(n);
  }

  // Band-0 nodes sharing a `lane` string form one unit behind a left tab. A lone member docks onto the tab.
  // Several members sit as separate cards in a padded frame: a peer bundle (`kind: "bundle"`) fills columns of
  // up to 4 rows, and any other lane is a chain with one column per stage (`laneCol`), spaced for the arrows between stages.
  const units = [];
  const unitOfNode = new Map();
  const unitByLaneId = new Map();
  const laneBuckets = new Map();
  for (const n of primary) {
    if (n.lane) {
      if (!laneBuckets.has(n.lane)) laneBuckets.set(n.lane, []);
      laneBuckets.get(n.lane).push(n);
    }
  }
  const seenLane = new Set();
  for (const n of primary) {
    if (n.lane) {
      if (seenLane.has(n.lane)) continue;
      seenLane.add(n.lane);
      const ms = laneBuckets.get(n.lane);
      const lMeta = laneMeta.get(n.lane);
      const laneKind = lMeta?.kind === "bundle" ? "bundle" : ms.length > 1 ? "chain" : "dock";
      const tabW = o.laneTabW;
      const stacked = ms.some(x => x.stack) || Boolean(lMeta?.stack);
      const extra = stacked ? o.stackOffset : 0;
      if (laneKind !== "dock") {
        let cols;
        if (laneKind === "bundle") {
          cols = [];
          for (let i = 0; i < ms.length; i += 4) cols.push(ms.slice(i, i + 4));
        } else {
          const hasExplicitCol = ms.some(x => x.laneColSpec !== null);
          const colMap = new Map();
          ms.forEach((m, idx) => {
            const c = hasExplicitCol ? (m.laneColSpec ?? 0) : idx;
            if (!colMap.has(c)) colMap.set(c, []);
            colMap.get(c).push(m);
          });
          cols = [...colMap.keys()].sort((a, b) => a - b).map(k => colMap.get(k));
        }
        const colGap = laneKind === "chain" ? o.chainGap : o.bundleGap;
        const colWs = cols.map(colNodes => Math.max(...colNodes.map(x => x.w)));
        const colHs = cols.map(colNodes => colNodes.reduce((s, x) => s + x.h, 0) + Math.max(0, colNodes.length - 1) * o.bundleGap);
        const innerW = colWs.reduce((s, cw) => s + cw, 0) + Math.max(0, cols.length - 1) * colGap;
        const stageOf = new Map(cols.flatMap((colNodes, cIdx) => colNodes.map(m => [m.id, cIdx])));
        const skipsStage = laneKind === "chain"
          && edges.some(e => stageOf.has(e.from) && stageOf.has(e.to) && Math.abs(stageOf.get(e.from) - stageOf.get(e.to)) > 1);
        const bypassH = skipsStage ? CHAIN_BYPASS : 0;
        const bodyW = tabW - 1 + o.bundlePad + innerW + o.bundlePad;
        const bodyH = o.bundlePad + Math.max(...colHs) + bypassH + o.bundlePad;
        let flatIdx = 0;
        cols.forEach((colNodes, cIdx) => {
          colNodes.forEach((m, rIdx) => {
            m.laneCol = cIdx;
            m.laneCols = cols.length;
            m.laneRow = rIdx;
            m.laneRows = colNodes.length;
            m.laneIndex = flatIdx++;
            m.laneSize = ms.length;
            m.dockLeft = false;
          });
        });
        const rowBudget = Math.min(4, Math.max(...cols.map(c => c.length)));
        const u = {
          id: `lane:${n.lane}`, laneId: n.lane, laneKind, isLane: true, nodes: ms, cols, colWs, colHs, colGap, bypassH, order: ms[0].order,
          rankMin: Math.max(...ms.map(x => x.rankMin)),
          tabW, bodyW, bodyH, stacked, extra, w: bodyW + extra, h: bodyH + extra, rowBudget,
          col: 0, subCol: 0, lx: 0, ly: 0, placed: false, attached: [], hasBottomRail: false, hasRailSrc: false,
        };
        units.push(u);
        unitByLaneId.set(n.lane, u);
        for (const m of ms) unitOfNode.set(m.id, u);
      } else {
        const m = ms[0];
        m.laneCol = 0;
        m.laneCols = 1;
        m.laneRow = 0;
        m.laneRows = 1;
        m.laneIndex = 0;
        m.laneSize = 1;
        m.dockLeft = true;
        const bodyW = tabW + m.w - 1;
        const u = {
          id: `lane:${n.lane}`, laneId: n.lane, laneKind, isLane: true, nodes: ms, cols: [ms], colWs: [m.w], order: m.order,
          rankMin: m.rankMin,
          tabW, bodyW, bodyH: m.h, stacked, extra, w: bodyW + extra, h: m.h + extra, rowBudget: 1,
          col: 0, subCol: 0, lx: 0, ly: 0, placed: false, attached: [], hasBottomRail: false, hasRailSrc: false,
        };
        units.push(u);
        unitByLaneId.set(n.lane, u);
        for (const m of ms) unitOfNode.set(m.id, u);
      }
    } else {
      const stacked = Boolean(n.stack);
      const extra = stacked ? o.stackOffset : 0;
      const u = {
        id: n.id, laneId: "", laneKind: "", isLane: false, nodes: [n], cols: [[n]], colWs: [n.w], order: n.order,
        rankMin: n.rankMin,
        tabW: 0, bodyW: n.w, bodyH: n.h, stacked, extra, w: n.w + extra, h: n.h + extra, rowBudget: 1,
        col: 0, subCol: 0, lx: 0, ly: 0, placed: false, attached: [], hasBottomRail: false, hasRailSrc: false,
      };
      units.push(u);
      unitOfNode.set(n.id, u);
    }
  }

  // Flag rail-source units and chains whose non-rightmost card exits downward into a collector rail.
  for (const e of edges) {
    if (e.route !== "rail") continue;
    const a = byId.get(e.from);
    if (!a) continue;
    const u = unitOfNode.get(a.id);
    if (u) u.hasRailSrc = true;
    const lu = a.lane ? unitByLaneId.get(a.lane) : null;
    if (lu?.laneKind === "chain" && a.laneCol < a.laneCols - 1) lu.hasBottomRail = true;
  }

  // Attach scale-out stubs directly below their target lane or node; orphan stubs fall back to normal units.
  for (const stub of attachedPending) {
    const target = unitByLaneId.get(stub.attachBelow) ?? unitOfNode.get(stub.attachBelow) ?? null;
    if (target) {
      if (!stub.explicitW) stub.w = target.bodyW;
      const gap = target.hasBottomRail ? o.laneGap + 6 : o.laneGap;
      target.attached.push({ node: stub, gap });
    } else {
      const u = {
        id: stub.id, laneId: "", isLane: false, nodes: [stub], cols: [[stub]], colWs: [stub.w], order: stub.order,
        rankMin: stub.rankMin,
        tabW: 0, bodyW: stub.w, bodyH: stub.h, stacked: false, extra: 0, w: stub.w, h: stub.h,
        col: 0, subCol: 0, lx: 0, ly: 0, placed: false, attached: [], hasBottomRail: false, hasRailSrc: false,
      };
      units.push(u);
      unitOfNode.set(stub.id, u);
    }
  }

  const unitPreds = new Map(units.map(u => [u.id, []]));
  for (const e of edges) {
    if (e.rank === false) continue;
    const uFrom = unitOfNode.get(e.from), uTo = unitOfNode.get(e.to);
    if (!uFrom || !uTo || uFrom === uTo) continue;
    unitPreds.get(uTo.id).push(uFrom);
  }
  const state = new Map();
  const colOf = u => {
    if (state.get(u.id) === 2) return u.col;
    state.set(u.id, 1);
    let col = u.rankMin;
    for (const p of unitPreds.get(u.id)) {
      if (state.get(p.id) === 1) continue;
      col = Math.max(col, colOf(p) + 1);
    }
    u.col = col;
    for (const n of u.nodes) n.col = col;
    state.set(u.id, 2);
    return col;
  };
  for (const u of units) colOf(u);

  const byCol = [];
  for (const u of units) (byCol[u.col] ??= []).push(u);
  const columns = byCol.filter(Boolean);
  // Center chunks on body height so horizontal PO -> stacked lane edges stay level; reserve stack extra between stacked siblings and below band 0.
  const unitBodyFootprint = u => u.bodyH + (u.attached.length ? u.extra : 0) + u.attached.reduce((sum, a) => sum + a.gap + a.node.h, 0);
  const chunkSpan = (chunk, gap) => {
    let total = 0;
    chunk.forEach((u, i) => {
      total += unitBodyFootprint(u);
      if (i < chunk.length - 1) total += gap + (u.attached.length ? 0 : u.extra);
    });
    return total;
  };
  const groupLanes = [];
  let H0 = 0;
  // Flat edgeless groups (e.g. direct sub-sessions or inferred runs) use a 2-column grid up to 6
  // items (2x1, 2x2, 2x3) so 1-6 agents fit at 100% zoom in a standard window, widening to 3+ only above 6.
  const hasSpecial = units.some(u => u.isLane || u.stacked || u.attached.length > 0);
  const isFlatGroup = !hasSpecial && columns.length === 1 && units.length >= 2 && units.every(u => unitPreds.get(u.id).length === 0);
  if (isFlatGroup) {
    const items = columns[0].map(u => u.nodes[0]);
    const gridCols = items.length <= 6 ? 2 : items.length <= 9 ? 3 : 4;
    const cellW = Math.max(...items.map(n => n.w));
    const cellH = Math.max(...items.map(n => n.h));
    items.forEach((n, idx) => {
      const c = idx % gridCols;
      const r = Math.floor(idx / gridCols);
      n.lx = c * (cellW + SUBCOLUMN_GAP) + (cellW - n.w) / 2;
      n.ly = r * (cellH + o.rowGap) + (cellH - n.h) / 2;
      n.subCol = c;
      n.placed = true;
    });
    const gridRows = Math.ceil(items.length / gridCols);
    H0 = gridRows * cellH + (gridRows - 1) * o.rowGap;
  } else {
    // Pack lane columns: leaf columns pack by card-row budget (max 4 rows per subcolumn) so 3-4 card
    // live bundles sit side-by-side; interior columns that feed a downstream column stay single-column
    // up to 540px height so subcolumns never sit in the path of col -> col+1 edges.
    const packChunks = (sorted, colHasLanes, maxPer, isInterior, gap) => {
      if (!colHasLanes) {
        const out = [];
        for (let i = 0; i < sorted.length; i += maxPer) out.push(sorted.slice(i, i + maxPer));
        return out;
      }
      if (isInterior) {
        const out = [];
        let cur = [];
        for (const u of sorted) {
          const next = [...cur, u];
          if (cur.length > 0 && chunkSpan(next, gap) > 540) {
            out.push(cur);
            cur = [u];
          } else {
            cur = next;
          }
        }
        if (cur.length) out.push(cur);
        return out;
      }
      const out = [];
      let cur = [], budget = 0;
      for (const u of sorted) {
        const cost = u.rowBudget ?? 1;
        if (cur.length > 0 && budget + cost > 4) {
          out.push(cur);
          cur = [u];
          budget = cost;
        } else {
          cur.push(u);
          budget += cost;
        }
      }
      if (cur.length) out.push(cur);
      return out;
    };
    const colPlans = columns.map((col, colIdx) => {
      const colHasLanes = col.some(u => u.isLane);
      const colHasRail = col.some(u => u.hasRailSrc);
      const isInterior = colIdx < columns.length - 1;
      const maxPer = colHasLanes ? Math.max(o.maxPerColumn, 4) : o.maxPerColumn;
      const gap = colHasLanes ? o.laneGap : o.rowGap;
      const subGap = colHasRail ? Math.max(SUBCOLUMN_GAP, 2 * o.railGap) : SUBCOLUMN_GAP;
      const chunks = packChunks(col, colHasLanes, maxPer, isInterior, gap);
      const maxChunkH = chunks.length ? Math.max(...chunks.map(ch => chunkSpan(ch, gap))) : 0;
      return { col, colHasLanes, colHasRail, isInterior, maxPer, gap, subGap, maxChunkH };
    });
    H0 = colPlans.length ? Math.max(...colPlans.map(p => p.maxChunkH)) : 0;
    let x = 0;
    for (const plan of colPlans) {
      const { col, colHasLanes, isInterior, maxPer, gap, subGap } = plan;
      const key = u => {
        const placed = unitPreds.get(u.id).filter(p => p.placed);
        return placed.length ? placed.reduce((sum, p) => sum + p.ly + p.bodyH / 2, 0) / placed.length : Infinity;
      };
      const sorted = col.map(u => ({ u, k: key(u) }))
        .sort((a, b) => (a.k === b.k ? 0 : a.k - b.k) || a.u.order - b.u.order)
        .map(item => item.u);
      const colW = Math.max(...sorted.map(u => u.w));
      const chunks = packChunks(sorted, colHasLanes, maxPer, isInterior, gap);
      chunks.forEach((chunk, s) => {
        const ch = chunkSpan(chunk, gap);
        let cy = (H0 - ch) / 2;
        const sx = x + s * (colW + subGap);
        chunk.forEach((u, idx) => {
          const ux = colHasLanes ? sx : sx + (colW - u.w) / 2;
          u.lx = ux;
          u.ly = cy;
          u.subCol = s;
          u.placed = true;
          if (u.isLane && u.laneKind !== "dock") {
            const laneColsMeta = [];
            let cx = ux + u.tabW - 1 + o.bundlePad;
            const innerH = u.bodyH - 2 * o.bundlePad - u.bypassH;
            u.cols.forEach((colNodes, cIdx) => {
              const cw = u.colWs[cIdx];
              // A chain centers each stage on the lane so a lone stage lines up with its parallel partners.
              let ry = cy + o.bundlePad + (u.laneKind === "chain" ? Math.round((innerH - u.colHs[cIdx]) / 2) : 0);
              const rowsMeta = [];
              for (const n of colNodes) {
                n.lx = cx;
                n.ly = ry;
                n.subCol = s;
                n.placed = true;
                rowsMeta.push({ id: n.id, y: ry, h: n.h });
                ry += n.h + o.bundleGap;
              }
              laneColsMeta.push({ x: cx, w: cw, rows: rowsMeta });
              cx += cw + u.colGap;
            });
            groupLanes.push({
              id: u.laneId, kind: u.laneKind, lx: ux, ly: cy, tabW: u.tabW, w: u.bodyW, h: u.bodyH,
              stacked: u.stacked, subCol: s, nodeIds: u.nodes.map(n => n.id), cols: laneColsMeta,
            });
          } else if (u.isLane) {
            const n = u.nodes[0];
            n.lx = ux + u.tabW - 1;
            n.ly = cy;
            n.subCol = s;
            n.placed = true;
            groupLanes.push({
              id: u.laneId, kind: "dock", lx: ux, ly: cy, tabW: u.tabW, w: u.bodyW, h: u.bodyH,
              stacked: u.stacked, subCol: s, nodeIds: [n.id], cols: [{ x: n.lx, w: n.w, rows: [{ id: n.id, y: cy, h: n.h }] }],
            });
          } else {
            const n = u.nodes[0];
            n.lx = ux;
            n.ly = cy;
            n.subCol = s;
            n.placed = true;
          }
          let ay = cy + u.bodyH + (u.attached.length ? u.extra : 0);
          for (const att of u.attached) {
            ay += att.gap;
            att.node.lx = ux;
            att.node.ly = ay;
            att.node.col = u.col;
            att.node.subCol = s;
            att.node.placed = true;
            ay += att.node.h;
          }
          cy += unitBodyFootprint(u) + (idx < chunk.length - 1 ? gap + (u.attached.length ? 0 : u.extra) : 0);
        });
      });
      x += chunks.length * colW + Math.max(0, chunks.length - 1) * subGap + o.colGap;
    }
  }

  const maxBand0Bottom = Math.max(
    0,
    ...band0All.map(n => (n.placed ? n.ly + n.h + (!n.lane && n.stack ? o.stackOffset : 0) : 0)),
    ...groupLanes.map(l => l.ly + l.h + (l.stacked ? o.stackOffset : 0)),
  );
  let y = maxBand0Bottom > 0 ? maxBand0Bottom + o.bandGap : 0;
  const bandRows = new Map();
  for (const n of list) {
    if (n.band <= 0) continue;
    if (!bandRows.has(n.band)) bandRows.set(n.band, []);
    bandRows.get(n.band).push(n);
  }
  for (const b of [...bandRows.keys()].sort((a, c) => a - c)) {
    const row = bandRows.get(b);
    let seq = 0;
    const keyed = row.map(n => {
      const anchors = n.alignTo.map(id => byId.get(id)).filter(a => a && a.placed && a.group === n.group);
      let cx;
      let clusterKey;
      if (anchors.length) {
        cx = anchors.reduce((sum, a) => sum + a.lx + a.w / 2, 0) / anchors.length;
        clusterKey = `a:${Math.round(cx)}`;
      } else {
        cx = seq + n.w / 2;
        seq += n.w + (n.stack ? o.stackOffset : 0) + BAND_MIN_GAP;
        clusterKey = `u:${n.id}`;
      }
      return { n, cx, clusterKey };
    });
    // Center nodes sharing the same alignTo centroid as a balanced cluster so multiple
    // reviewers beneath one worker never skew off to the right.
    const clusters = new Map();
    for (const item of keyed) {
      if (!clusters.has(item.clusterKey)) clusters.set(item.clusterKey, []);
      clusters.get(item.clusterKey).push(item);
    }
    const wants = [];
    for (const items of clusters.values()) {
      items.sort((a, c) => a.n.order - c.n.order);
      const effW = n => n.w + (n.stack ? o.stackOffset : 0);
      const totalW = items.reduce((sum, it) => sum + effW(it.n), 0) + Math.max(0, items.length - 1) * BAND_MIN_GAP;
      let startX = items[0].cx - totalW / 2;
      for (const it of items) {
        wants.push({ n: it.n, x: startX, effW: effW(it.n) });
        startX += effW(it.n) + BAND_MIN_GAP;
      }
    }
    wants.sort((a, c) => a.x - c.x || a.n.order - c.n.order);
    const rowH = Math.max(...row.map(n => n.h + (n.stack ? o.stackOffset : 0)));
    let cursor = -Infinity;
    for (const want of wants) {
      const nx = Math.max(want.x, cursor);
      want.n.lx = nx;
      want.n.ly = y + (rowH - (want.n.h + (want.n.stack ? o.stackOffset : 0))) / 2;
      want.n.placed = true;
      cursor = nx + want.effW + BAND_MIN_GAP;
    }
    y += rowH + o.bandGap;
  }

  const allX = [...list.map(n => n.lx), ...groupLanes.map(l => l.lx)];
  const allY = [...list.map(n => n.ly), ...groupLanes.map(l => l.ly)];
  const minX = Math.min(...allX), minY = Math.min(...allY);
  for (const n of list) {
    n.lx -= minX;
    n.ly -= minY;
  }
  for (const l of groupLanes) {
    l.lx -= minX;
    l.ly -= minY;
    for (const c of l.cols) {
      c.x -= minX;
      for (const r of c.rows) r.y -= minY;
    }
  }
  const laneLocalById = new Map(groupLanes.map(l => [l.id, l]));
  let maxRailRight = 0;
  for (const e of edges) {
    if (e.route !== "rail") continue;
    const a = byId.get(e.from);
    if (!a) continue;
    const srcRight = a.lane && laneLocalById.has(a.lane)
      ? laneLocalById.get(a.lane).lx + laneLocalById.get(a.lane).w
      : a.lx + a.w;
    if (srcRight + o.railGap + 4 > maxRailRight) maxRailRight = srcRight + o.railGap + 4;
  }
  const maxRight = Math.max(
    maxRailRight,
    ...list.map(n => n.lx + n.w + (!n.lane && n.stack ? o.stackOffset : 0)),
    ...groupLanes.map(l => l.lx + l.w + (l.stacked ? o.stackOffset : 0)),
  );
  const maxBottom = Math.max(
    ...list.map(n => n.ly + n.h + (!n.lane && n.stack ? o.stackOffset : 0)),
    ...groupLanes.map(l => l.ly + l.h + (l.stacked ? o.stackOffset : 0)),
  );
  return { w: maxRight, h: maxBottom, empty: false, lanes: groupLanes };
}

const SIDE_NORMAL = { r: [1, 0], l: [-1, 0], t: [0, -1], b: [0, 1] };

function portOn(rect, side, offset) {
  const cx = rect.x + rect.w / 2, cy = rect.y + rect.h / 2;
  if (side === "r") return [rect.x + rect.w, cy + offset];
  if (side === "l") return [rect.x, cy + offset];
  if (side === "t") return [cx + offset, rect.y];
  return [cx + offset, rect.y + rect.h];
}

function arrowAt([px, py], [nx, ny], length) {
  const tip = [px + nx * ARROW_GAP, py + ny * ARROW_GAP];
  const base = [px + nx * (ARROW_GAP + length), py + ny * (ARROW_GAP + length)];
  const perp = [-ny, nx];
  return {
    head: [tip, [base[0] + perp[0] * ARROW_HALF, base[1] + perp[1] * ARROW_HALF], [base[0] - perp[0] * ARROW_HALF, base[1] - perp[1] * ARROW_HALF]],
    base: { x: base[0], y: base[1] },
  };
}

/** A point on an edge's curve or polyline, from port to port. */
export function edgePoint(edge, t) {
  if (Array.isArray(edge.points) && edge.points.length >= 2) {
    const segs = [];
    let total = 0;
    for (let i = 0; i < edge.points.length - 1; i++) {
      const [ax, ay] = edge.points[i], [bx, by] = edge.points[i + 1];
      const len = Math.hypot(bx - ax, by - ay);
      segs.push({ ax, ay, bx, by, len });
      total += len;
    }
    if (total <= 0) return { x: edge.points[0][0], y: edge.points[0][1] };
    let target = Math.max(0, Math.min(1, t)) * total;
    for (const seg of segs) {
      if (target <= seg.len || seg === segs.at(-1)) {
        const f = seg.len > 0 ? target / seg.len : 0;
        return { x: seg.ax + (seg.bx - seg.ax) * f, y: seg.ay + (seg.by - seg.ay) * f };
      }
      target -= seg.len;
    }
  }
  const u = 1 - t;
  const a = u * u * u, b = 3 * u * u * t, c = 3 * u * t * t, d = t * t * t;
  return {
    x: a * edge.x1 + b * edge.c1x + c * edge.c2x + d * edge.x2,
    y: a * edge.y1 + b * edge.c1y + c * edge.c2y + d * edge.y2,
  };
}

/** Where a pill for `text` sits on `edge`: the middle, then .35/.65, then 14px above/below. */
export function placeLabel(layout, edge, text, { px = 10, h = 18, avoid = [] } = {}) {
  const w = Math.round(estimateTextWidth(text, px) + 21);
  const overlapsRect = (x, y, r, pad) => x - w / 2 < r.x + r.w + pad && x + w / 2 > r.x - pad
    && y - h / 2 < r.y + r.h + pad && y + h / 2 > r.y - pad;
  const hits = ({ x, y }) => layout.nodes.some(n => overlapsRect(x, y, n, 4))
    || avoid.some(r => overlapsRect(x, y, r, 3));
  const mid = edgePoint(edge, 0.5);
  const dy = h + 6;
  const dx = w + 10;
  const spot = [
    mid,
    edgePoint(edge, 0.35),
    edgePoint(edge, 0.65),
    { x: mid.x, y: mid.y - dy },
    { x: mid.x, y: mid.y + dy },
    { x: mid.x + dx, y: mid.y },
    { x: mid.x - dx, y: mid.y },
    { x: mid.x, y: mid.y - dy * 1.6 },
    { x: mid.x, y: mid.y + dy * 1.6 },
  ].find(p => !hits(p)) ?? mid;
  return { text, x: Math.round(spot.x - w / 2), y: Math.round(spot.y - h / 2), w, h };
}

/**
 * Deterministic O(V+E) layered layout: band-0 nodes and docked 2D lanes in longest-path columns per
 * group, higher bands in rows aligned under their targets, explicit groups stacked as framed
 * regions, and the implicit group (nodes without a group) in a column on their left.
 */
export function layoutFlow({ nodes = [], edges = [], groups = [], lanes = [] } = {}, options = {}) {
  const o = normOptions(options);
  const dropped = [];
  const groupList = [];
  const groupIds = new Set();
  for (const g of groups ?? []) {
    if (!g || typeof g.id !== "string" || !g.id || groupIds.has(g.id)) { dropped.push(`group:${g?.id}`); continue; }
    groupIds.add(g.id);
    groupList.push(g);
  }
  const laneMeta = new Map();
  for (const l of lanes ?? []) {
    if (l && typeof l.id === "string" && l.id && !laneMeta.has(l.id)) laneMeta.set(l.id, l);
  }
  const list = [];
  const byId = new Map();
  for (const n of nodes ?? []) {
    if (!n || typeof n.id !== "string" || !n.id || byId.has(n.id) || groupIds.has(n.id)) { dropped.push(`node:${n?.id}`); continue; }
    const rawBand = Number(n.band);
    const rawRank = Number(n.rank);
    const rawLaneCol = n.laneCol !== undefined && n.laneCol !== null ? Number(n.laneCol) : null;
    const band = Number.isFinite(rawBand) && rawBand > 0 ? Math.floor(rawBand) : 0;
    const explicitW = Number(n.w) > 0 && Number.isFinite(Number(n.w));
    const rec = {
      id: n.id, group: groupIds.has(n.group) ? n.group : "",
      band,
      rankMin: Number.isFinite(rawRank) && rawRank > 0 ? Math.floor(rawRank) : 0,
      alignTo: Array.isArray(n.alignTo) ? n.alignTo : [],
      lane: band === 0 && typeof n.lane === "string" && n.lane ? n.lane : "",
      laneColSpec: Number.isInteger(rawLaneCol) && rawLaneCol >= 0 ? rawLaneCol : null,
      stack: Boolean(n.stack),
      attachBelow: band === 0 && typeof n.attachBelow === "string" && n.attachBelow ? n.attachBelow : "",
      explicitW,
      w: explicitW ? Number(n.w) : o.nodeW,
      h: Number(n.h) > 0 && Number.isFinite(Number(n.h)) ? Number(n.h) : o.nodeH,
      data: n.data,
      order: list.length, col: 0, subCol: 0, lx: 0, ly: 0, placed: false,
      laneCol: 0, laneCols: 0, laneRow: 0, laneRows: 0,
      laneIndex: -1, laneSize: 0, dockLeft: false,
    };
    list.push(rec);
    byId.set(n.id, rec);
  }
  const known = id => byId.has(id) || groupIds.has(id);
  const edgeList = [];
  const edgeIds = new Set();
  for (const e of edges ?? []) {
    if (!e || typeof e.id !== "string" || !e.id || edgeIds.has(e.id) || e.from === e.to || !known(e.from) || !known(e.to)) {
      dropped.push(`edge:${e?.id}`);
      continue;
    }
    edgeIds.add(e.id);
    edgeList.push(e);
  }

  const members = new Map([["", []], ...groupList.map(g => [g.id, []])]);
  for (const n of list) members.get(n.group).push(n);
  const groupEdges = new Map([["", []], ...groupList.map(g => [g.id, []])]);
  for (const e of edgeList) {
    const a = byId.get(e.from), b = byId.get(e.to);
    if (a && b && a.group === b.group) groupEdges.get(a.group).push(e);
  }
  const local = new Map([...members].map(([gid, ms]) => [gid, layoutGroup(ms, groupEdges.get(gid), byId, o, laneMeta)]));

  const implicit = local.get("");
  const framed = groupList.map(g => {
    const l = local.get(g.id);
    const hasSideSubLanes = (l.lanes ?? []).some(ln => ln.subCol >= 1);
    const extraTop = hasSideSubLanes ? 14 : 0;
    const cw = l.empty ? o.nodeW : l.w, ch = l.empty ? 24 : l.h;
    return { g, extraTop, w: cw + 2 * o.groupPadX, h: ch + o.groupPadTop + extraTop + o.groupPadBottom, x: 0, y: 0 };
  });
  const stackH = framed.reduce((sum, f) => sum + f.h, 0) + Math.max(0, framed.length - 1) * o.groupGap;
  const hasImplicit = !implicit.empty;
  const stackX = o.pad + (hasImplicit && framed.length ? implicit.w + o.colGap : 0);
  const totalH = Math.max(stackH, hasImplicit ? implicit.h : 0);
  const outLanes = [];
  const place = (gid, ox, oy) => {
    for (const n of members.get(gid)) {
      n.x = Math.round(ox + n.lx);
      n.y = Math.round(oy + n.ly);
      n.w = Math.round(n.w);
      n.h = Math.round(n.h);
    }
    for (const l of local.get(gid)?.lanes ?? []) {
      const meta = laneMeta.get(l.id);
      outLanes.push({
        id: l.id, group: gid, kind: l.kind ?? "dock",
        x: Math.round(ox + l.lx), y: Math.round(oy + l.ly),
        tabW: Math.round(l.tabW), w: Math.round(l.w), h: Math.round(l.h),
        stacked: l.stacked, subCol: l.subCol, nodeIds: l.nodeIds,
        cols: l.cols.map(c => ({
          x: Math.round(ox + c.x), w: Math.round(c.w),
          rows: c.rows.map(r => ({ id: r.id, y: Math.round(oy + r.y), h: Math.round(r.h) })),
        })),
        label: meta?.label ?? "", data: meta?.data,
      });
    }
  };
  if (hasImplicit) place("", o.pad, o.pad + (totalH - implicit.h) / 2);
  let gy = o.pad + (totalH - stackH) / 2;
  for (const f of framed) {
    f.x = Math.round(stackX);
    f.y = Math.round(gy);
    f.w = Math.round(f.w);
    f.h = Math.round(f.h);
    place(f.g.id, f.x + o.groupPadX, f.y + o.groupPadTop + f.extraTop);
    gy += f.h + o.groupGap;
  }

  const outGroups = framed.map(f => ({ id: f.g.id, label: f.g.label ?? "", data: f.g.data, x: f.x, y: f.y, w: f.w, h: f.h }));
  const groupRect = new Map(outGroups.map(g => [g.id, g]));
  const laneRect = new Map(outLanes.map(l => [l.id, l]));
  const rect = id => byId.get(id) ?? groupRect.get(id);

  // Precompute shared collector-rail X per (group, source column, sub-column) so multi-subcolumn layouts never cross cards.
  const railXByBus = new Map();
  for (const e of edgeList) {
    if (e.route !== "rail") continue;
    const aNode = byId.get(e.from);
    if (!aNode) continue;
    const busKey = `${aNode.group}\u0001${aNode.col}\u0001${aNode.subCol}`;
    const srcRight = aNode.lane && laneRect.has(aNode.lane)
      ? laneRect.get(aNode.lane).x + laneRect.get(aNode.lane).w
      : aNode.x + aNode.w;
    const nextX = srcRight + o.railGap;
    if (nextX > (railXByBus.get(busKey) ?? -Infinity)) railXByBus.set(busKey, nextX);
  }

  // A chain card with stages to its right: its outward wires leave the lane instead of crossing those stages.
  const innerStage = n => Boolean(n?.lane && laneRect.get(n.lane)?.kind === "chain" && n.laneCol < n.laneCols - 1);

  // Choose sides, then spread the ports that share a side by where their other end is.
  const plans = edgeList.map((e, index) => {
    const a = rect(e.from), b = rect(e.to);
    const aNode = byId.get(e.from), bNode = byId.get(e.to);
    const bLane = bNode?.lane ? laneRect.get(bNode.lane) : null;
    if (e.route === "rail" && aNode && bNode) {
      const busKey = `${aNode.group}\u0001${aNode.col}\u0001${aNode.subCol}`;
      const mergeBusKey = `${aNode.group}\u0001${aNode.col}`;
      const railX = railXByBus.get(busKey) ?? (a.x + a.w + o.railGap);
      const fromSide = innerStage(aNode) ? "b" : "r";
      return {
        e, index, a, b, aNode, bNode, route: "rail", fromSide, toSide: "t",
        fromOffset: 0, toOffset: 0, busKey, mergeBusKey, railX,
        acx: railX, acy: a.y + a.h / 2, bcx: b.x + b.w / 2, bcy: b.y + b.h / 2,
      };
    }
    // A downward wire with no route of its own is a curve between the two cards. When that curve would cross another
    // card or another lane's box, the wire takes the gutter instead.
    const blockedDrop = () => {
      if ((e.route && e.route !== "auto") || aNode.group !== bNode.group) return false;
      const x1 = a.x + a.w / 2, y1 = a.y + a.h, x2 = b.x + b.w / 2, y2 = b.y;
      const d = Math.max(24, Math.abs(y2 - y1) * 0.5), m = 6;
      const boxes = [
        ...list.filter(n => n.group === aNode.group && n.id !== aNode.id && n.id !== bNode.id),
        ...outLanes.filter(l => l.group === aNode.group && l.id !== aNode.lane && l.id !== bNode.lane)
          .map(l => ({ x: l.x, y: l.y, w: l.w + (l.stacked ? o.stackOffset : 0), h: l.h + (l.stacked ? o.stackOffset : 0) })),
      ];
      for (let t = 0.05; t < 1; t += 0.05) {
        const u = 1 - t, k1 = u * u * u + 3 * u * u * t, k2 = 1 - k1;
        const px = k1 * x1 + k2 * x2;
        const py = u * u * u * y1 + 3 * u * u * t * (y1 + d) + 3 * u * t * t * (y2 - d) + t * t * t * y2;
        if (boxes.some(r => px > r.x - m && px < r.x + r.w + m && py > r.y - m && py < r.y + r.h + m)) return true;
      }
      return false;
    };
    if (aNode && bNode && bNode.band > aNode.band && (e.route === "gutter" || blockedDrop())) {
      return {
        e, index, a, b, aNode, bNode, route: "gutter", fromSide: "b", toSide: "t",
        fromOffset: 0, toOffset: 0, busKey: null, mergeBusKey: null, railX: 0,
        acx: a.x + a.w / 2, acy: a.y + a.h / 2, bcx: b.x + b.w / 2, bcy: b.y + b.h / 2,
      };
    }
    // Horizontal incoming edge to a side-by-side (subCol >= 1) lane/bundle routes over a clean top trunk into the tab top.
    if (aNode && bNode && bLane && bNode.subCol >= 1 && aNode.band === 0 && bNode.band === 0 && aNode.lane !== bNode.lane) {
      return {
        e, index, a, b, aNode, bNode, route: "trunk", fromSide: "r", toSide: "t",
        fromOffset: 0, toOffset: 0, busKey: null, mergeBusKey: null, railX: 0,
        acx: a.x + a.w / 2, acy: a.y + a.h / 2, bcx: bLane.x + bLane.tabW / 2, bcy: bLane.y,
      };
    }
    let route = e.route === "h" || e.route === "v" ? e.route : (!aNode || !bNode || aNode.band === bNode.band ? "h" : "v");
    let fromSide, toSide;
    const acx = a.x + a.w / 2, bcx = b.x + b.w / 2, acy = a.y + a.h / 2, bcy = b.y + b.h / 2;
    if (route === "h") {
      const sameGroupBand0 = aNode && bNode && aNode.group === bNode.group && aNode.band === 0 && bNode.band === 0;
      const skipsCol = sameGroupBand0 && bNode.col > aNode.col + 1 && Math.abs(acy - bcy) < Math.max(a.h, b.h);
      const sameCol = sameGroupBand0 && bNode.col === aNode.col;
      const chainStep = bLane?.kind === "chain" && aNode?.lane === bNode.lane ? bNode.laneCol - aNode.laneCol : 0;
      if (Math.abs(chainStep) > 1) {
        // Skipping a stage inside one chain: run under the cards instead of through the stages in between.
        route = "bypass";
        fromSide = "b";
        toSide = "b";
      } else if (chainStep) {
        // Stage to stage inside one chain: a plain arrow across the gap between the two cards.
        fromSide = chainStep > 0 ? "r" : "l";
        toSide = chainStep > 0 ? "l" : "r";
      } else if (sameCol) {
        route = "v";
        fromSide = bcy >= acy ? "b" : "t";
        toSide = bcy >= acy ? "t" : "b";
      } else if (bLane?.kind === "chain" && bNode.laneCol > 0) {
        // External edge targeting a later stage of a chain routes via top/bottom instead of crossing the earlier stages.
        route = "v";
        fromSide = bcy >= acy ? "b" : "t";
        toSide = bcy >= acy ? "t" : "b";
      } else if (skipsCol || (aNode && bNode && bcx <= acx)) {
        route = "hb";
        fromSide = "b";
        toSide = "b";
      } else {
        fromSide = "r";
        toSide = "l";
      }
    } else if (bcy >= acy) { fromSide = "b"; toSide = "t"; }
    else { fromSide = "t"; toSide = "b"; }
    return { e, index, a, b, aNode, bNode, route, fromSide, toSide, fromOffset: 0, toOffset: 0, busKey: null, mergeBusKey: null, railX: 0, bcx, bcy, acx, acy };
  });
  // Once one downward wire of a card takes the gutter, its sibling wires to the same band share that trunk
  // instead of curving across it.
  const gutterTrunks = new Set(plans.filter(p => p.route === "gutter").map(p => `${p.e.from}\u0001${p.bNode.band}`));
  for (const p of plans) {
    if (p.route === "v" && p.fromSide === "b" && p.aNode && p.bNode && (!p.e.route || p.e.route === "auto")
      && gutterTrunks.has(`${p.e.from}\u0001${p.bNode.band}`)) p.route = "gutter";
  }
  const sides = new Map();
  const enlist = (id, side, plan, end, other, mergeKey = null) => {
    if (!byId.has(id)) return;
    const key = `${id}\u0001${side}`;
    if (!sides.has(key)) sides.set(key, []);
    const listForSide = sides.get(key);
    if (mergeKey) {
      const hit = listForSide.find(entry => entry.mergeKey === mergeKey);
      if (hit) { hit.plans.push(plan); return; }
    }
    listForSide.push({ plans: [plan], end, other, side, node: byId.get(id), mergeKey });
  };
  for (const plan of plans) {
    const vertical = s => s === "t" || s === "b";
    if (plan.route === "rail") {
      enlist(plan.e.to, "t", plan, "to", plan.railX, `rail:${plan.mergeBusKey}`);
      continue;
    }
    if (plan.route === "gutter") {
      enlist(plan.e.from, "b", plan, "from", plan.acx, `gutter:${plan.e.from}`);
      enlist(plan.e.to, "t", plan, "to", plan.acx);
      continue;
    }
    if (plan.route === "trunk") {
      enlist(plan.e.from, "r", plan, "from", plan.bcy, `trunk:${plan.e.from}`);
      continue;
    }
    const bLane = plan.bNode?.lane ? laneRect.get(plan.bNode.lane) : null;
    const isBundleEntry = Boolean(bLane?.kind === "bundle" && plan.toSide === "l");
    const fromMerge = isBundleEntry ? `bundle:${plan.e.from}>${bLane.id}` : null;
    const otherFrom = isBundleEntry ? (bLane.y + bLane.h / 2) : (vertical(plan.fromSide) ? plan.bcx : plan.bcy);
    enlist(plan.e.from, plan.fromSide, plan, "from", otherFrom, fromMerge);
    if (!isBundleEntry) {
      enlist(plan.e.to, plan.toSide, plan, "to", vertical(plan.toSide) ? plan.acx : plan.acy);
    }
  }
  for (const entries of sides.values()) {
    entries.sort((p, q) => p.other - q.other || p.plans[0].index - q.plans[0].index);
    const { node, side } = entries[0];
    const span = (side === "t" || side === "b" ? node.w : node.h) / 2 - 6;
    entries.forEach((entry, i) => {
      const offset = Math.max(-span, Math.min(span, (i - (entries.length - 1) / 2) * o.portGap));
      for (const plan of entry.plans) {
        plan[entry.end === "from" ? "fromOffset" : "toOffset"] = offset;
      }
    });
  }

  const outEdges = plans.map(plan => {
    const { e, a, b, aNode, bNode, route } = plan;
    if (route === "rail") {
      const fromBottom = innerStage(aNode);
      const x1 = fromBottom ? a.x + a.w - 12 : a.x + a.w;
      const y1 = fromBottom ? a.y + a.h : a.y + a.h / 2;
      const [x2, y2] = portOn(b, "t", plan.toOffset);
      const railX = plan.railX;
      const midY = b.y - Math.round(o.bandGap / 2);
      const laneBottom = fromBottom ? laneRect.get(aNode.lane).y + laneRect.get(aNode.lane).h : 0;
      const turnY = laneBottom + Math.round(o.laneGap / 2);
      const points = fromBottom
        ? [[x1, y1], [x1, turnY], [railX, turnY], [railX, midY], [x2, midY], [x2, y2]]
        : [[x1, y1], [railX, y1], [railX, midY], [x2, midY], [x2, y2]];
      const n1 = SIDE_NORMAL[plan.fromSide], n2 = SIDE_NORMAL.t;
      const to = arrowAt([x2, y2], n2, o.arrow);
      // No reverse arrowhead on the bottom exit: it would sit inside the lane frame's padding.
      const from = fromBottom ? { head: null, base: { x: x1, y: y1 } } : arrowAt([x1, y1], n1, o.arrow);
      const edge = {
        id: e.id, from: e.from, to: e.to, data: e.data, route: "rail",
        fromNode: true, toNode: true,
        x1, y1, c1x: railX, c1y: y1, c2x: railX, c2y: midY, x2, y2,
        points, arrowTo: to.head, arrowFrom: from.head, baseTo: to.base, baseFrom: from.base,
        mid: null, label: null,
      };
      edge.mid = edgePoint(edge, 0.5);
      return edge;
    }
    if (route === "gutter") {
      const [x1, y1] = portOn(a, "b", plan.fromOffset);
      const [x2, y2] = portOn(b, "t", plan.toOffset);
      const corridorY = b.y - Math.round(o.bandGap / 2);
      const obstacles = list.filter(n => n.group === aNode.group && n.id !== aNode.id && n.id !== bNode.id
        && n.band < bNode.band
        && n.y + n.h > y1 && n.y < corridorY
        && x1 >= n.x - 6 && x1 <= n.x + n.w + 6);
      let points;
      if (obstacles.length) {
        // A source inside a lane turns below the lane, clear of its frame and tab.
        const aLane = aNode.lane ? laneRect.get(aNode.lane) : null;
        const obsTop = Math.min(...obstacles.map(n => n.y));
        const minObsX = Math.min(aLane?.x ?? a.x, ...obstacles.map(n => n.x));
        const gutterX = Math.max(8, minObsX - 10);
        const dropY = aLane && aLane.kind !== "dock"
          ? Math.round((aLane.y + aLane.h + obsTop) / 2)
          : Math.max(y1 + 6, Math.min(y1 + 10, obsTop - 6));
        points = [[x1, y1], [x1, dropY], [gutterX, dropY], [gutterX, corridorY], [x2, corridorY], [x2, y2]];
      } else {
        points = [[x1, y1], [x1, corridorY], [x2, corridorY], [x2, y2]];
      }
      const to = arrowAt([x2, y2], SIDE_NORMAL.t, o.arrow), from = arrowAt([x1, y1], SIDE_NORMAL.b, o.arrow);
      const edge = {
        id: e.id, from: e.from, to: e.to, data: e.data, route: "gutter",
        fromNode: true, toNode: true,
        x1, y1, c1x: x1, c1y: corridorY, c2x: x2, c2y: corridorY, x2, y2,
        points, arrowTo: to.head, arrowFrom: from.head, baseTo: to.base, baseFrom: from.base,
        mid: null, label: null,
      };
      edge.mid = edgePoint(edge, 0.5);
      return edge;
    }
    if (route === "trunk") {
      const bLane = laneRect.get(bNode.lane);
      const [x1, y1] = portOn(a, "r", plan.fromOffset);
      const x2 = bLane.x + Math.round(bLane.tabW / 2);
      const y2 = bLane.y;
      const trunkY = bLane.y - 14;
      const stepX = x1 + 14;
      const points = [[x1, y1], [stepX, y1], [stepX, trunkY], [x2, trunkY], [x2, y2]];
      const to = arrowAt([x2, y2], SIDE_NORMAL.t, o.arrow), from = arrowAt([x1, y1], SIDE_NORMAL.r, o.arrow);
      const edge = {
        id: e.id, from: e.from, to: e.to, data: e.data, route: "trunk",
        fromNode: true, toNode: true,
        x1, y1, c1x: stepX, c1y: trunkY, c2x: x2, c2y: trunkY, x2, y2,
        points, arrowTo: to.head, arrowFrom: from.head, baseTo: to.base, baseFrom: from.base,
        mid: null, label: null,
      };
      edge.mid = edgePoint(edge, 0.5);
      return edge;
    }
    if (route === "bypass") {
      const lane = laneRect.get(aNode.lane);
      const [x1, y1] = portOn(a, "b", plan.fromOffset);
      const [x2, y2] = portOn(b, "b", plan.toOffset);
      const runY = lane.y + lane.h - o.bundlePad - Math.round(CHAIN_BYPASS * 0.4);
      const to = arrowAt([x2, y2], SIDE_NORMAL.b, o.arrow), from = arrowAt([x1, y1], SIDE_NORMAL.b, o.arrow);
      const edge = {
        id: e.id, from: e.from, to: e.to, data: e.data, route: "bypass",
        fromNode: true, toNode: true,
        x1, y1, c1x: x1, c1y: runY, c2x: x2, c2y: runY, x2, y2,
        points: [[x1, y1], [x1, runY], [x2, runY], [x2, y2]],
        arrowTo: to.head, arrowFrom: from.head, baseTo: to.base, baseFrom: from.base,
        mid: null, label: null,
      };
      edge.mid = edgePoint(edge, 0.5);
      return edge;
    }
    // Snap horizontal outer ports of lane members to the tab left edge or the lane's right edge so wires from outside never cross the tab or another stage.
    const bLane = bNode?.lane ? laneRect.get(bNode.lane) : null;
    const withinLane = Boolean(aNode?.lane && aNode.lane === bNode?.lane);
    const aRect = plan.fromSide === "r" && !withinLane && innerStage(aNode)
      ? laneRect.get(aNode.lane)
      : a;
    const bRect = plan.toSide === "l" && bLane && !withinLane && (bLane.kind === "bundle" || bNode.laneCol === 0)
      ? bLane
      : b;
    const [x1, y1] = portOn(aRect, plan.fromSide, plan.fromOffset);
    const [x2, y2] = portOn(bRect, plan.toSide, plan.toOffset);
    const n1 = SIDE_NORMAL[plan.fromSide], n2 = SIDE_NORMAL[plan.toSide];
    let d1, d2;
    if (route === "h") d1 = d2 = Math.max(28, Math.abs(x2 - x1) * 0.5);
    else if (route === "v") d1 = d2 = Math.max(24, Math.abs(y2 - y1) * 0.5);
    else {
      const floor = Math.max(a.y + a.h, b.y + b.h) + DETOUR;
      d1 = floor - y1;
      d2 = floor - y2;
    }
    const to = arrowAt([x2, y2], n2, o.arrow), from = arrowAt([x1, y1], n1, o.arrow);
    const edge = {
      id: e.id, from: e.from, to: e.to, data: e.data, route,
      fromNode: byId.has(e.from), toNode: byId.has(e.to),
      x1, y1, c1x: x1 + n1[0] * d1, c1y: y1 + n1[1] * d1, c2x: x2 + n2[0] * d2, c2y: y2 + n2[1] * d2, x2, y2,
      points: null, arrowTo: to.head, arrowFrom: from.head, baseTo: to.base, baseFrom: from.base,
      mid: null, label: null,
    };
    edge.mid = edgePoint(edge, 0.5);
    return edge;
  });

  const outNodes = list.map(n => ({
    id: n.id, group: n.group, band: n.band, col: n.col, subCol: n.subCol,
    lane: n.lane, laneCol: n.laneCol, laneCols: n.laneCols, laneRow: n.laneRow, laneRows: n.laneRows,
    laneIndex: n.laneIndex, laneSize: n.laneSize,
    dockLeft: n.dockLeft,
    stack: n.stack, attachBelow: n.attachBelow,
    data: n.data, x: n.x, y: n.y, w: n.w, h: n.h,
  }));
  const nodeMap = new Map(outNodes.map(n => [n.id, n]));
  const edgeMap = new Map(outEdges.map(e => [e.id, e]));
  const layout = {
    width: 0, height: 0, signature: "", dropped, groups: outGroups, lanes: outLanes, nodes: outNodes, edges: outEdges,
  };
  Object.defineProperties(layout, {
    node: { value: id => nodeMap.get(id) ?? null },
    edge: { value: id => edgeMap.get(id) ?? null },
    group: { value: id => groupRect.get(id) ?? null },
    lane: { value: id => laneRect.get(id) ?? null },
  });
  outEdges.forEach((edge, i) => {
    const text = edgeList[i]?.label;
    if (text) edge.label = placeLabel(layout, edge, text);
  });
  const railXs = outEdges.flatMap(e => (e.points ? e.points.map(p => p[0]) : []));
  const railYs = outEdges.flatMap(e => (e.points ? e.points.map(p => p[1]) : []));
  layout.width = Math.ceil(Math.max(
    0,
    ...outNodes.map(n => n.x + n.w + (!n.lane && n.stack ? o.stackOffset : 0)),
    ...outLanes.map(l => l.x + l.w + (l.stacked ? o.stackOffset : 0)),
    ...outGroups.map(g => g.x + g.w),
    ...railXs,
  ) + o.pad);
  layout.height = Math.ceil(Math.max(
    0,
    ...outNodes.map(n => n.y + n.h + (!n.lane && n.stack ? o.stackOffset : 0)),
    ...outLanes.map(l => l.y + l.h + (l.stacked ? o.stackOffset : 0)),
    ...outGroups.map(g => g.y + g.h),
    ...railYs,
  ) + o.pad);
  const r = v => Math.round(v * 10) / 10;
  layout.signature = fnv([
    `${layout.width}x${layout.height}:${o.arrow}`,
    ...outNodes.map(n => `${n.id}:${n.x},${n.y},${n.w},${n.h}:${n.lane}:${n.laneCol}`),
    ...outLanes.map(l => `L${l.id}:${l.x},${l.y},${l.w},${l.h}:${l.stacked ? 1 : 0}`),
    ...outGroups.map(g => `${g.id}:${g.x},${g.y},${g.w},${g.h}`),
    ...outEdges.map(e => (e.points
      ? `${e.id}:P${e.points.map(([px, py]) => `${r(px)},${r(py)}`).join(";")}`
      : `${e.id}:${e.route}:${r(e.x1)},${r(e.y1)},${r(e.c1x)},${r(e.c1y)},${r(e.c2x)},${r(e.c2y)},${r(e.x2)},${r(e.y2)}`)),
  ].join("|"));
  return layout;
}

/** The node itself, its lane/attachment family, the nodes one edge away, and those edges. */
export function neighborsOf(layout, nodeId) {
  const nodes = new Set(), edges = new Set();
  if (!nodeId) return { nodes, edges };
  nodes.add(nodeId);
  const self = layout?.node?.(nodeId);
  if (self?.lane) {
    const lane = layout?.lane?.(self.lane);
    for (const id of lane?.nodeIds ?? []) nodes.add(id);
  }
  if (self?.attachBelow) {
    const targetLane = layout?.lane?.(self.attachBelow);
    if (targetLane) for (const id of targetLane.nodeIds ?? []) nodes.add(id);
    else if (layout?.node?.(self.attachBelow)) nodes.add(self.attachBelow);
  }
  for (const e of layout?.edges ?? []) {
    if (e.from !== nodeId && e.to !== nodeId) continue;
    edges.add(e.id);
    nodes.add(e.from === nodeId ? e.to : e.from);
  }
  return { nodes, edges };
}

const quantize = z => Math.round(z * 20) / 20;

/** The zoom (in .05 steps, never above `max`) and pan that center the whole layout. */
export function fitView(layout, vw, vh, { pad = 24, min = 0.25, max = 1, insets = null } = {}) {
  const W = Math.max(1, layout?.width ?? 1), H = Math.max(1, layout?.height ?? 1);
  const top = insets?.top ?? pad, right = insets?.right ?? pad, bottom = insets?.bottom ?? pad, left = insets?.left ?? pad;
  const availW = Math.max(80, vw - left - right);
  const availH = Math.max(80, vh - top - bottom);
  const raw = Math.min(availW / W, availH / H);
  const zoom = Math.min(max, Math.max(min, Math.floor(raw * 20 + 1e-6) / 20));
  const cx = left + availW / 2, cy = top + availH / 2;
  return { zoom, panX: Math.round((W * zoom) / 2 - cx), panY: Math.round((H * zoom) / 2 - cy) };
}

/** The pan that puts a node (or group) in the middle of the viewport at `zoom`. */
export function centerOn(layout, id, vw, vh, zoom) {
  const r = layout?.node?.(id) ?? layout?.group?.(id);
  if (!r) return null;
  return { panX: Math.round((r.x + r.w / 2) * zoom - vw / 2), panY: Math.round((r.y + r.h / 2) * zoom - vh / 2) };
}

/** Zooms about a viewport point, keeping the world point under it fixed. */
export function zoomAt(view, nextZoom, px, py) {
  const wx = (px + view.panX) / view.zoom, wy = (py + view.panY) / view.zoom;
  return { zoom: nextZoom, panX: wx * nextZoom - px, panY: wy * nextZoom - py };
}

/** Keeps at least `keep` px of the layout inside the viewport on each axis. */
export function clampPan(layout, view, vw, vh, keep = 80) {
  const W = (layout?.width ?? 0) * view.zoom, H = (layout?.height ?? 0) * view.zoom;
  const kx = Math.min(keep, W, vw), ky = Math.min(keep, H, vh);
  return {
    zoom: view.zoom,
    panX: Math.min(W - kx, Math.max(kx - vw, view.panX)),
    panY: Math.min(H - ky, Math.max(ky - vh, view.panY)),
  };
}

/**
 * The part of polyline `points` that no polyline in `drawn` already covers from the same start.
 * A dashed batch strokes a shared trunk once with this; stroking it twice overlays two dash
 * phases and the trunk reads as a denser line than the branches.
 * `back` restarts that far before a split where the drawn polyline turns away, to cover the
 * stretch its rounded corner leaves bare. Returns `points` itself when nothing is shared, and
 * fewer than two points when it is covered entirely.
 */
export function trimSharedLead(points, drawn, back = 0) {
  const same = (a, b) => Math.abs(a[0] - b[0]) < 0.5 && Math.abs(a[1] - b[1]) < 0.5;
  const dist = (a, b) => Math.hypot(b[0] - a[0], b[1] - a[1]);
  let best = points, bestLen = 0;
  for (const other of drawn) {
    if (!same(points[0], other[0])) continue;
    let k = 1, len = 0;
    while (k < points.length && k < other.length && same(points[k], other[k])) len += dist(points[k - 1], points[k++]);
    let rest = points.slice(k - 1);
    if (k < points.length && k < other.length) {
      const o = points[k - 1], a = points[k], b = other[k];
      const la = dist(o, a), lb = dist(o, b);
      const cross = (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0]);
      const dot = (a[0] - o[0]) * (b[0] - o[0]) + (a[1] - o[1]) * (b[1] - o[1]);
      if (la > 0 && lb > 0 && dot > 0 && Math.abs(cross) / la < 0.5) {
        if (lb >= la) {
          rest = points.slice(k);
          len += la;
        } else {
          const t = Math.max(0, lb - back) / la;
          rest = [[o[0] + (a[0] - o[0]) * t, o[1] + (a[1] - o[1]) * t], ...points.slice(k)];
          len += lb;
        }
      }
    }
    if (len > bestLen) { bestLen = len; best = rest; }
  }
  return best;
}

export { quantize as quantizeZoom };
