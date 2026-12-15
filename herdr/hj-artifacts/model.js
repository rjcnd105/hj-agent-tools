import { validReportBlock } from "./report-schema.js";

// The grid owns layout and ephemeral state. The CLI owns filtering, counts and cursor encoding.
export const MOD = "hj-artifacts";
export const FIRST = 24;
export const MORE = 48;
export const FACE_VERSION = 2;
export const CARD_FOOTER_HEIGHT = 68;
export const CARD_PAD = 12;
export const SECTION_HEIGHT = 40;
export const cardFace = (row) => {
  const face = row.face;
  return face?.face === FACE_VERSION && typeof face.title === "string" && face.title.trim() &&
    typeof face.verdict === "string" && face.verdict.trim() &&
    [face.status_label, face.ask, face.lead].every((value) => value == null || typeof value === "string") &&
    (face.block == null || validReportBlock(face.block)) ? face : null;
};
// The page edge is wider than the gutter, so the grid reads as one block inside the pane.
const INSET = 16, GAP = 12, MIN = 180, MAX = 320;

export function gridMetrics(width) {
  // S4's 564/756/948/1140 boundary table is authoritative. Insets reduce
  // actual card width, not the number of columns chosen at those breakpoints.
  const cols = width < 316 ? 1 : Math.max(2, Math.min(6, Math.floor((width + GAP) / (MIN + GAP))));
  const cardWidth = Math.max(1, Math.min(MAX, Math.floor((width - 2 * INSET - (cols - 1) * GAP) / cols)));
  const faceHeight = Math.max(196, Math.min(260, Math.round(cardWidth * 1.05)));
  return { cols, cardWidth, faceHeight, cardHeight: faceHeight + CARD_FOOTER_HEIGHT + 2, gap: GAP, inset: INSET };
}

export function authorKey(author) {
  if (!author?.address || !Number.isSafeInteger(author.created_ms)) return null;
  const { address, machine, created_ms } = author;
  const qualified = machine && !address.includes("/") ? `${machine}/${address}` : address;
  return `${qualified}@${created_ms}`;
}

// agents() covers panes, while terminals() also covers unplaced live sub-agents.
export function liveAuthors(agents, terminals, machines) {
  const byAddress = new Map(agents.map((agent) => [agent.address, agent]));
  const terms = new Map(terminals.map((term) => [term.address, term]));
  const locationOf = (term) => {
    const seen = new Set();
    while (term && !seen.has(term.address)) {
      seen.add(term.address);
      const agent = byAddress.get(term.address);
      if (agent) return agent;
      const parent = typeof term.parent === "string" ? term.parent : term.parent?.address;
      term = terms.get(parent);
    }
    return null;
  };
  const offline = new Set(machines.filter((m) => m.layout === "unavailable").map((m) => m.name));
  const result = new Map();
  for (const term of terminals) {
    const machine = term.machine || (term.address?.includes("/") ? term.address.split("/")[0] : null);
    if (term.state !== "live" || offline.has(machine)) continue;
    const agent = byAddress.get(term.address);
    if (!agent && !(term.parent && term.status)) continue;
    const key = authorKey(term);
    if (key) {
      const location = agent ?? locationOf(term);
      result.set(key, {
        address: term.address, machine, created_ms: term.created_ms,
        pane: agent?.pane ?? null, status: agent?.status ?? term.status?.state ?? term.status,
        // The owner knows an agent by the name on its pane or tab; the session title is the agent's own wording.
        name: agent?.pane_name || location?.tab_name || cleanTitle(agent?.title ?? term.title) || term.name,
        program: agent?.program ?? term.program, app: agent?.app ?? term.status?.app ?? term.report?.app,
        cwd: term.foreground?.cwd || term.cwd,
        space: location?.space, space_name: location?.space_name, tab_name: location?.tab_name,
      });
    }
  }
  return result;
}

function cleanTitle(title) {
  return (title ?? "").replace(/^\[ [!.] \] /, "").replace(/^[^\p{L}\p{N}~/\p{Ps}\p{Pi}]+/u, "").trim();
}

// The cursor is opaque to the mod. The grid still needs a total order for cards across pages.
export const newestFirst = (a, b) => b.published_ms - a.published_ms || (a.id < b.id ? 1 : a.id > b.id ? -1 : 0);

export const cardCursor = (id) => `card:${id}`;
export const sectionCursor = (id) => `section:${id}`;

export function splitRows(rows, live, myTurn = false) {
  const result = { live: [], ended: [] };
  for (const row of [...rows].sort((a, b) => Number(Boolean(a.confirmed)) - Number(Boolean(b.confirmed)) || newestFirst(a, b))) {
    result[!row.confirmed && !myTurn && live.has(authorKey(row.author)) ? "live" : "ended"].push(row);
  }
  return result;
}

export function gridRows(sections, folded, metrics, { loading = false, footer = null, myTurn = false } = {}) {
  const rows = [];
  // Without section labels the first cards still need air below the toolbar.
  if (myTurn) rows.push({ key: "artifacts-top", spacer: true, height: 12 });
  for (const section of myTurn ? ["ended"] : ["live", "ended"]) {
    if (!myTurn) rows.push({ key: sectionCursor(section), section, height: SECTION_HEIGHT });
    if (!myTurn && folded[section]) continue;
    const cards = sections[section];
    const loadingMore = section === "ended" && loading;
    const count = loadingMore ? Math.ceil(cards.length / metrics.cols) * metrics.cols + metrics.cols : cards.length;
    for (let i = 0; i < count; i += metrics.cols) {
      const group = cards.slice(i, i + metrics.cols);
      rows.push({ key: group.length ? cardCursor(group[0].id) : "artifacts-loading-more", cards: group,
        skeletons: loadingMore ? metrics.cols - group.length : 0, height: metrics.cardHeight + metrics.gap });
    }
    if (section === "ended" && footer) rows.push({ key: footer, footer, height: 36 });
  }
  return rows;
}

export function nearEnd({ top, height, total }) {
  return height > 0 && total <= top + height * 2.5;
}

export const CACHE = "data/hj-artifacts/cache";

export function listArgs({ store, live, scope, filter, myTurn }, after = null, limit = after === null ? FIRST : MORE) {
  return ["--store", store, "list", "--live", live.join(","),
    ...(scope ? ["--scope", scope] : []), ...(filter ? ["--filter", filter] : []), ...(myTurn ? ["--my-turn"] : []),
    ...(after === null ? [] : ["--after", after]), "--limit", String(limit), "--json"];
}

function parsePage(data, first) {
  const page = first ? data?.ended : data;
  const validRows = (rows) => Array.isArray(rows) && rows.every((r) =>
    typeof r?.id === "string" && typeof r.title === "string" && Number.isSafeInteger(r.published_ms));
  if (!validRows(page?.rows) || (first && !validRows(data?.live)) ||
      !(page.next === null || (typeof page.next === "string" && page.next)) ||
      !Number.isSafeInteger(page.total) || page.total < 0) throw new Error("ade 목록 응답 형식이 올바르지 않습니다");
  return page;
}

export class Pages {
  constructor() { this.reset(); }

  reset() {
    this.rows = new Map();
    this.liveCount = 0;
    this.pages = 0;
    this.next = null;
    this.total = 0;
    this.active = null;
    this.error = null;
    this.failed = null;
    this.requested = new Set();
  }

  // Changing the query abandons the old request. An out-of-order callback cannot touch the new grid.
  begin(first, { retry = false } = {}) {
    if (this.active || (!first && (!this.next || (this.failed === "more" && !retry)))) return null;
    const after = first ? null : this.next;
    if (!first && this.requested.has(after)) return null;
    if (!first) this.requested.add(after);
    this.failed = null;
    this.error = null;
    // A republish can remove a row from a filter without telling us which id changed.
    // Re-read just the loaded prefix on refresh; only the CLI can validate membership.
    const limit = first ? Math.max(FIRST, this.rows.size - this.liveCount) : MORE;
    return this.active = { first, after, limit };
  }

  finish(request, data) {
    if (this.active !== request) return false;
    const page = parsePage(data, request.first);
    if (!request.first && page.next !== null && this.requested.has(page.next)) {
      throw new Error("ade 목록에서 같은 커서가 반복됐습니다");
    }
    if (request.first) {
      this.rows = new Map([...data.live, ...page.rows].map((row) => [row.id, row]));
      this.liveCount = data.live.length;
      this.requested.clear();
      this.pages = Math.max(1, this.pages);
    } else {
      for (const row of page.rows) this.rows.set(row.id, row);
      this.pages++;
    }
    this.next = page.next;
    this.total = page.total;
    this.active = null;
    return true;
  }

  fail(request, message) {
    if (this.active !== request) return false;
    this.active = null;
    this.requested.delete(request.after);
    this.failed = request.first ? "first" : "more";
    this.error = message;
    return true;
  }
}

export function artifactsTab(space, panes) {
  return space?.tabs.find((tab) => panes.some((pane) => pane.tab === tab.id && pane.mod === MOD)) ?? null;
}

export function tabAction(space, panes, previous, { selectOnly = false } = {}) {
  const tab = artifactsTab(space, panes);
  const current = space?.tabs.find((item) => item.active);
  if (!tab) return { command: "tab.new", args: { name: "보고서", mod: MOD, props: {}, ...(space ? { space: space.id } : {}) }, remember: current?.id };
  if (tab.id !== current?.id) return { command: "tab.select", args: { id: tab.id }, remember: current?.id };
  if (selectOnly) return { command: "tab.select", args: { id: tab.id } };
  if (previous !== tab.id && space.tabs.some((item) => item.id === previous)) {
    return { command: "tab.select", args: { id: previous } };
  }
  return { command: "tab.prev" };
}
