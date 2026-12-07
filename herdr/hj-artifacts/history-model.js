export const historyKind = (kind) => kind === "choice" || kind === "qa" || kind === "version";

const timeOrder = (a, b) => a.created_ms - b.created_ms || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0);

// Use the CLI's current-version block links and the pin projection's placement,
// never the old anchors. One projection serves the sidebar, gutter and header.
export function historyModel(model, { placed, outdated, feedback }) {
  const entries = (model.history ?? []).filter((entry) => historyKind(entry.kind));
  const byId = new Map(entries.map((entry) => [entry.id, entry]));
  const byBlock = new Map(), nested = new Map();
  for (const entry of entries) if (entry.block != null) {
    if (!byBlock.has(entry.block)) byBlock.set(entry.block, []);
    byBlock.get(entry.block).push(entry);
  }
  const pin = (thread, outdated = false) => ({ id: thread.id, kind: "pin", created_ms: thread.created_ms,
    block: outdated ? null : thread.location.block, thread, outdated });
  const threads = [...placed.map((thread) => pin(thread)), ...outdated.map((thread) => pin(thread, true)),
    ...feedback.map((thread) => ({ id: thread.id, kind: "feedback", created_ms: thread.created_ms, block: null, thread }))];
  for (const row of threads) if (byId.has(row.thread.entry)) {
    const id = row.thread.entry;
    if (!nested.has(id)) nested.set(id, []);
    nested.get(id).push(row);
  }
  for (const rows of nested.values()) rows.sort(timeOrder);
  const counts = [
    ["의견", threads.filter((row) => !row.outdated && !row.thread.resolved).length],
    ["선택", entries.filter(({ kind }) => kind === "choice").length],
    ["질문", entries.filter(({ kind }) => kind === "qa").length],
  ];
  return { entries, byId, byBlock, nested, stream: [...entries, ...threads].sort(timeOrder),
    title: ["히스토리", ...counts.filter(([, n]) => n).map(([label, n]) => `${label} ${n}`)].join(" · ") };
}

export function historyRows(history, filter, openOnly, block = null) {
  const inBlock = (row) => block == null || row.block === block;
  const isVisibleEntry = (row) => inBlock(row) && (filter === "All" ||
    (filter === "Choices" && row.kind === "choice") || (filter === "Questions" && row.kind === "qa"));
  return history.stream.filter((row) => {
    if (!row.thread) return isVisibleEntry(row);
    // A thread attached to a visible entry belongs under it even when resolved.
    const parent = history.byId.get(row.thread.entry);
    if (parent && isVisibleEntry(parent)) return false;
    if (!inBlock(row) || (openOnly && row.thread.resolved)) return false;
    return filter === "All" || (filter === "Pins" && row.kind === "pin") ||
      (filter === "Feedback" && row.kind === "feedback") || (filter === "Questions" && row.thread.intent === "ask");
  });
}

export const historyBlock = (row) => row?.kind === "version" ? row.changed[0] : row?.block;
export const hasOpenAsk = (history, id) => history.nested.get(id)?.some(({ thread }) => thread.intent === "ask" && !thread.resolved);
