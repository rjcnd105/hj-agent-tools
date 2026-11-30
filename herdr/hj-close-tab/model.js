// Pure decision logic for guarding Cmd+W tab close when an agent is active.

export const GUARD_STATUSES = new Set(["working", "blocked", "done"]);

export function resolveTargetTab(spaces, focused) {
  const list = Array.isArray(spaces) ? spaces : [];
  const focusedTabId = focused?.tab ?? null;
  if (focusedTabId) {
    for (const space of list) {
      const tab = (space?.tabs ?? []).find((t) => t?.id === focusedTabId);
      if (tab) return { space, tab };
    }
  }
  const activeSpace = list.find((s) => s?.active);
  const activeTab = (activeSpace?.tabs ?? []).find((t) => t?.active);
  if (activeSpace && activeTab) return { space: activeSpace, tab: activeTab };
  return null;
}

export function activeAgentsInTab({ tab, agents = [], panes = [] }) {
  if (!tab) return [];
  const found = [];
  const seen = new Set();

  for (const a of agents ?? []) {
    if (a?.tab !== tab.id || !GUARD_STATUSES.has(a.status)) continue;
    const key = a.address || a.pane;
    if (key) {
      if (seen.has(key)) continue;
      seen.add(key);
    }
    found.push({
      address: a.address ?? null,
      name: a.program?.name || a.app || "Agent",
      status: a.status,
      title: a.title || "",
    });
  }

  for (const p of panes ?? []) {
    if (p?.tab !== tab.id || !GUARD_STATUSES.has(p.status)) continue;
    const key = p.terminal || p.pane;
    if (key && seen.has(key)) continue;
    if (key) seen.add(key);
    found.push({
      address: p.terminal ?? null,
      name: p.program?.name || p.app || "Agent",
      status: p.status,
      title: p.title || "",
    });
  }

  if (found.length === 0 && GUARD_STATUSES.has(tab.status)) {
    found.push({
      address: null,
      name: "Agent",
      status: tab.status,
      title: "",
    });
  }

  return found;
}

export function planTabClose({ spaces = [], focused = null, agents = [], panes = [] }) {
  const target = resolveTargetTab(spaces, focused);
  if (!target) return { action: "noop" };

  const { space, tab } = target;
  const active = activeAgentsInTab({ tab, agents, panes });
  if (active.length === 0) {
    return { action: "close", tabId: tab.id };
  }

  const isLastTab = (space.tabs ?? []).length <= 1;
  const tabLabel = tab.named ? `"${tab.name}"` : `tab ${tab.name || tab.index}`;
  const title = isLastTab ? `Close ${space.name}?` : `Close ${tabLabel}?`;

  const lines = active.map((a) => {
    const cleanTitle = (a.title || "").replace(/^[^\p{L}\p{N}\p{Ps}\p{Pi}]+/u, "").trim();
    const extra = cleanTitle && cleanTitle !== a.name && cleanTitle !== a.address ? ` — ${cleanTitle}` : "";
    return `• ${a.name} (${a.status})${extra}`;
  });
  const suffix = isLastTab
    ? `This is the last tab in ${space.name}, so closing it will close the space and stop ${active.length === 1 ? "this agent" : "these agents"}.`
    : `Closing this tab will stop ${active.length === 1 ? "this agent" : "these agents"}.`;

  return {
    action: "confirm",
    height: Math.min(340, 175 + Math.max(0, active.length - 1) * 20),
    props: {
      title,
      detail: `${lines.join("\n")}\n\n${suffix}`,
      command: { name: "tab.close", args: { id: tab.id, confirmed: true } },
    },
  };
}
