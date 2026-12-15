const sections = [
  ["hold", "막힌 결정"], ["proceed", "권고안으로 진행 중"], ["action", "폼·조치"], ["snoozed", "미룬 항목"],
];

const runsOf = card => [card.source.run, ...card.linked.map(id => id.split(".")[0])].filter(Boolean);

export function scopeChoices(cards, field, project) {
  const values = field === "project" ? cards.map(card => card.source.project_root)
    : cards.filter(card => !project || card.source.project_root === project).flatMap(runsOf);
  return [...new Set(values.filter(Boolean))].sort();
}

export function scopedGroups(groups, project, run, pending) {
  if (!groups) return null;
  const matches = card => (!project || card.source.project_root === project) && (!run || runsOf(card).includes(run));
  const scoped = { answered: [], outbox: [], open: 0 };
  for (const [section] of sections) {
    scoped[section] = groups[section].filter(matches);
    if (section !== "snoozed") scoped.open += scoped[section].length;
  }
  for (const card of groups.answered) {
    if (matches(card)) scoped[pending(card) ? "outbox" : "answered"].push(card);
  }
  return scoped;
}

export function inboxRows(groups, tab, expanded) {
  if (!groups) return [];
  if (tab === "answered" || tab === "outbox") return groups[tab].map(card => ({ card, section: tab }));
  return sections.flatMap(([id, label]) => {
    const cards = groups[id];
    if (!cards.length) return [];
    const folded = id === "snoozed" && !expanded;
    return [{ id, label, count: cards.length, folded }, ...(folded ? [] : cards.map(card => ({ card, section: id })))];
  });
}

// Match by identity across watch refreshes; when an answer removes its row, the next row takes its place.
export function selection(rows, key, index = 0) {
  const cards = rows.filter(row => row.card).map(row => row.card);
  const found = cards.findIndex(card => card.key === key);
  const at = found >= 0 ? found : Math.max(0, Math.min(index, cards.length - 1));
  return { cards, index: at, card: cards[at], row: rows.findIndex(row => row.card && row.card === cards[at]) };
}

export function sourceLabel(card) {
  const { project_root, from, run } = card.source;
  const project = project_root?.split("/").filter(Boolean).at(-1);
  return [project || card.report?.title || run || "개인 세션", from || card.recipient?.name].filter(Boolean).join(" · ");
}

export function stateLabel({ state, kind, category, answer, while_pending }, section) {
  if (section === "snoozed") return "미룸";
  if (state === "dismissed") return "제외됨";
  if (state === "done") return "완료";
  if (state === "answered") {
    if (section === "outbox") return "전달 대기";
    if (answer?.delivery?.state === "delivered") return "전달됨";
    return kind === "form" ? "제출됨" : "답변함";
  }
  if (kind === "form") return "폼";
  if (kind === "action") return ({ auth: "로그인", permission: "권한", verify: "검증", secret: "시크릿" })[category] ?? "조치";
  return while_pending === "hold" ? "답변 대기" : "진행 중";
}
