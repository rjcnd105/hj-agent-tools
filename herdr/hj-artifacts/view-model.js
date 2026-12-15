import { CACHE } from "./model.js";

export const BODY_MAX = 1040, PROSE_MAX = 760, OVERVIEW_MAX = 800;
export const SIDE_BY_SIDE = 660;

export function viewArgs(store, cache, id) {
  return ["--store", store, "view", "--cache", cache, "--json", "--", id];
}

export function mediaPath(src) {
  return typeof src === "string" && /^[a-f0-9]+\.(png|jpe?g|webp|gif|svg)$/.test(src) ? `${CACHE}/${src}` : null;
}

export function picturePath(block, overview = false) {
  if (block.kind !== "image" || !block.video) return mediaPath(block.src);
  return (overview ? null : mediaPath(block.video.preview)) ?? mediaPath(block.video.poster);
}

// Preserve the zero-based ADE view wire index across display projections, not Markdown source order.
export const numbered = (rows) => rows.map((item, index) => ({ item, index }));
export const traceRows = (block, mode) => numbered(block.rows).filter(({ item }) => mode !== "bad" || item.bad);
export function compareRows(block, mode) {
  const rows = numbered(block.rows);
  const picked = rows.filter(({ item }) => item.pick);
  return picked.length ? mode === "pick" ? picked : [...picked, ...rows.filter(({ item }) => !item.pick)] : rows;
}

export function overviewEntries(model) {
  const sections = new Map(model.sections.map((s) => [s.id, s]));
  const blocks = new Map(model.sections.flatMap((s) => s.blocks.map((b) => [b.id, b])));
  const todo = blocks.get(model.overview.todo) ?? null;
  return {
    todo,
    entries: model.overview.sections.map((entry) => ({
      ...entry, title: sections.get(entry.section).title,
      blocks: entry.show.map(({ block, as }) => ({ block: blocks.get(block), mode: as })),
    })),
  };
}

// Approximate text only to choose an initial fold count. Actual GPUI layout can fold
// more if the installed font or a rich text view makes the measured page taller.
const pixels = (s, size) => [...(s ?? "")].reduce((px, c) => px + (/[^\u0000-\u00ff]/.test(c) ? size : size * 0.55), 0);
function lines(value, width, size, line = size + 5) {
  return value ? Math.max(1, Math.ceil(pixels(value.t, size) / Math.max(1, width))) * line : 0;
}

// Reserve room for entire values before painting. Keep the original wire indices
// for bars and captions; if necessary, remove the baseline before later values.
export function faceStatsStart(series, width, { size, gap, slots = series.length, packed = false }) {
  let first = Math.max(0, series.length - 1), sum = 0, max = 0;
  for (let i = series.length - 1; i >= 0; i--) {
    const px = Math.ceil(pixels(series[i].v, size)) + 2;
    sum += px;
    max = Math.max(max, px);
    const count = slots - i;
    const needed = packed ? sum : count * max;
    // Adding any earlier value can only increase the required width.
    if (needed + (count - 1) * gap > width) break;
    first = i;
  }
  return first;
}

export function traceGeometry(nodes, width) {
  const desired = nodes.map((node) => Math.max(60, pixels(node.name, 12) + 16));
  const count = Math.min(nodes.length, Math.max(1, Math.floor((width + 28) / 88)));
  const lanes = Math.ceil(nodes.length / count);
  const slot = (width + 28) / count;
  return {
    height: lanes * 80,
    boxes: nodes.map((_, i) => {
      const w = Math.min(Math.max(1, slot - 28), desired[i]);
      return { x: (i % count) * slot + (slot - 28 - w) / 2, y: 20 + Math.floor(i / count) * 80, w };
    }),
  };
}

export function bandColumns(width, count) {
  return Math.min(Math.max(1, count), Math.max(1, Math.floor((width + 8) / 148)));
}

function blockHeight(b, mode, width) {
  const title = b.title ? 21 : 0;
  switch (b.kind) {
    case "stats": {
      const cols = bandColumns(width, b.rows.length);
      return title + Math.ceil(b.rows.length / cols) * (b.rows.some((r) => r.series.length > 1) ? 72 : 62);
    }
    case "trace": return title + (b.path ? traceGeometry(b.path.nodes, width - 16).height : 0) +
      (b.phases.length ? 48 : 0) + traceRows(b, mode).reduce((h, { item }) => h +
        8 + Math.max(lines(item.text, width * 0.58, 13), lines(item.datum, width * 0.24, 12)), 0);
    case "compare": return title + 26 + compareRows(b, mode).length * 42;
    case "decision": return title + lines(b.q, width, 13) + 4 + b.opts.reduce((h, opt) => h + 14 +
      Math.max(lines(opt.name, width * 0.26, 13), lines(opt.cons, width * 0.66, 13)), 0) + (b.defer ? 29 : 0);
    case "states": {
      const cols = bandColumns(width, b.band.groups.length);
      let height = title + (b.band.note ? 19 : 0);
      const available = width / cols - 18;
      for (let i = 0; i < b.band.groups.length; i += cols) height += 8 + Math.max(...b.band.groups.slice(i, i + cols).map((g) => {
        const itemWidth = (item) => pixels(item.name.t, 12) + item.what.reduce((a, value) => a + pixels(value.t, 11) + 5, 0);
        const packed = g.items.every((item) => !item.what.length)
          ? Math.ceil(g.items.reduce((sum, item) => sum + itemWidth(item) + 8, 0) / Math.max(1, available))
          : g.items.reduce((sum, item) => sum + Math.ceil(itemWidth(item) / Math.max(1, available)), 0);
        return 32 + packed * 19;
      }));
      return height;
    }
    case "todo": return title + 24 + b.rows.reduce((h, r) => h + 20 + lines(r.what, width - 26, 12), 0);
    default: return title + 40;
  }
}

export function overviewOrder(variant) {
  if (variant === "ask-first") return ["goal", "ask", "verdict", "risk", "sections", "gaps"];
  if (variant === "leads") return ["goal", "verdict", "ask", "sections"];
  return ["goal", "verdict", "ask", "risk", "sections", "gaps"];
}

/** Derive compact right-aligned TOC micro-badges for a section from its live blocks and reader state. */
export function tocBadges(section, { decisionState = null, formSubmitted = false } = {}) {
  const badges = [];
  const blocks = section?.blocks ?? [];
  let pendingDecisions = 0, doneDecisions = 0;
  let pendingForms = 0, doneForms = 0;
  let unverified = 0, failed = 0, openTodos = 0;
  for (const b of blocks) {
    if (b.kind === "decision") {
      const state = decisionState?.(b.id);
      if (state === "done" || state === "answered") doneDecisions++;
      else if (state !== "dismissed") pendingDecisions++;
    } else if (b.kind === "form") {
      if (formSubmitted) doneForms++;
      else pendingForms++;
    } else if (b.kind === "states") {
      for (const g of b.band?.groups ?? []) {
        if (g.tone === "wn") unverified += g.count ?? 0;
        else if (g.tone === "hi") failed += g.count ?? 0;
      }
    } else if (b.kind === "todo" && (b.open ?? 0) > 0) {
      openTodos += b.open;
    }
  }
  if (pendingDecisions > 0) badges.push({ text: `결정 필요 ${pendingDecisions}`, tone: "accent" });
  else if (doneDecisions > 0) badges.push({ text: "선택 완료", tone: "ok" });
  if (pendingForms > 0) badges.push({ text: pendingForms > 1 ? `응답 필요 ${pendingForms}` : "응답 필요", tone: "accent" });
  else if (doneForms > 0) badges.push({ text: "제출 완료", tone: "ok" });
  if (failed > 0) badges.push({ text: `실패 ${failed}`, tone: "bad" });
  if (unverified > 0) badges.push({ text: `미확인 ${unverified}`, tone: "warn" });
  if (openTodos > 0) badges.push({ text: `할 일 ${openTodos}`, tone: "warn" });
  if (badges.length) return badges;

  const kinds = [];
  const add = (name) => { if (!kinds.includes(name)) kinds.push(name); };
  for (const b of blocks) {
    if (b.kind === "stats") add("지표");
    else if (b.kind === "trace") add("흐름도");
    else if (b.kind === "compare") add("비교");
    else if (b.kind === "table") add(b.verified > 0 ? "수식표" : "표");
    else if (b.kind === "figure" || b.kind === "image") add("차트");
  }
  if (kinds.length) badges.push({ text: kinds.slice(0, 2).join(" · "), tone: "muted" });
  return badges;
}

export function fitOverview(model, width, height, minimumFolds = 0, variant = "now") {
  const { entries, todo } = overviewEntries(model);
  // The verdict's neighbours: what the work was for, and what to do.
  const asideHeight = (model.head.ask ? 18 + lines(model.head.ask, width - 64, 13, 18) : 25) +
    (model.head.goal ? 8 + lines(model.head.goal, width - 32, 13, 18) : 0);
  if (variant === "leads") {
    const groups = entries.map((entry) => ({ ...entry, blocks: entry.rank === 1 ? entry.blocks.slice(0, 1) : [], collapsed: false }));
    return { groups, folded: [], height: 52 + lines(model.head.verdict, width, 22, 28) + asideHeight +
      groups.reduce((total, group) => total + 24 + group.blocks.reduce((h, { block, mode }) => h + blockHeight(block, mode, width), 0), 0) };
  }
  const budget = Math.min(OVERVIEW_MAX, height);
  const canFold = entries.filter((entry) => entry.blocks.length).sort((a, b) => b.rank - a.rank);
  const folded = new Set();
  const isPair = ({ block, mode }) => mode === "band" || (block.kind === "stats" && block.rows.length <= 3);
  const head = 36 + lines(model.head.verdict, width, 22, 28) + asideHeight +
    (model.head.risk ? 6 + lines(model.head.risk, width - 110, 12, 17) : 0);
  const gapWidth = model.head.gaps.length && width >= SIDE_BY_SIDE ? (width - 24) / model.head.gaps.length : width;
  const gapLines = model.head.gaps.map((g) => lines(g, gapWidth - 16, 12));
  const gaps = gapLines.length ? 36 + (width >= SIDE_BY_SIDE ? Math.max(...gapLines) : gapLines.reduce((a, b) => a + b, 0)) : 0;
  function layout() {
    let paired = false, total = 16 + head + gaps + 16;
    const groups = entries.map((entry) => {
      const collapsed = folded.has(entry.section);
      const blocks = collapsed ? [] : entry.blocks.map((b) => {
        const side = Boolean(todo && !paired && isPair(b));
        paired ||= side;
        const height = blockHeight(b.block, b.mode, side && width >= SIDE_BY_SIDE ? width * 0.6 - 8 : width);
        total += (side ? width >= SIDE_BY_SIDE ? Math.max(height, blockHeight(todo, "compact", width * 0.4 - 8))
          : height + 8 + blockHeight(todo, "compact", width) : height) + 4;
        return { ...b, todo: side ? todo : null };
      });
      total += 14 + Math.max(19, lines(entry.title, width - 42, 14));
      if (!blocks.length) total += lines(entry.lead, width, 13);
      return { ...entry, blocks, collapsed };
    });
    return { groups, height: total, folded: [...folded] };
  }
  let result = layout();
  for (const entry of canFold) {
    if (folded.size >= minimumFolds && result.height <= budget) break;
    folded.add(entry.section);
    result = layout();
  }
  return result;
}

// Step 0 is the overview. Number keys keep addressing level-two findings.
export function stepTarget(sections, step, key) {
  if (key === "0") return 0;
  if (/^[1-5]$/.test(key)) return sections.map((s, i) => s.level === 2 ? i + 1 : null)
    .filter((index) => index !== null)[Number(key) - 1] ?? null;
  if (key === "space" || key === "alt-down") return Math.min(sections.length, step + 1);
  if (key === "shift-space" || key === "alt-up") return Math.max(0, step - 1);
  return null;
}

// Targets are sorted offsets in the same continuous scroll area; 0 is the overview.
export function sectionTarget(sections, scrollY, key) {
  if (key === "0") return 0;
  if (/^[1-5]$/.test(key)) return sections.filter((s) => s.level === 2)[Number(key) - 1]?.y ?? null;
  if (key === "alt-down") return sections.find(({ y }) => y > scrollY + 1)?.y ?? null;
  if (key === "alt-up") return sections.findLast(({ y }) => y < scrollY - 1)?.y ?? 0;
  return null;
}
