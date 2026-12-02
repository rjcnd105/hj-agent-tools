// Herdr snapshots and hc-team CLI argv, with no UI or process dependencies.

export const MAX_ROLE_INSTANCES = 8;
export const MAX_TOTAL_ROLES = 12;

export const ROLE_CARDINALITIES = [
  { key: "fixed", label: "1 고정", default: true, scalable: false, hint: () => "팀 시작 시 1개 실행. 추가 확장 없음." },
  { key: "one-to-n", label: "1~N", default: true, scalable: true, hint: id => `팀 시작 시 1개 실행. PO가 필요하면 ${id || "worker"}-2, ${id || "worker"}-3… 추가.` },
  { key: "zero-to-one", label: "0~1", default: false, scalable: false, hint: () => "기본으로는 실행 안 함. 필요할 때 1개만 호출." },
  { key: "zero-to-n", label: "0~N", default: false, scalable: true, hint: () => "기본으로는 실행 안 함. 필요할 때 여러 개 호출." },
];

export function roleCardinality(role) {
  const isDefault = role?.default !== false;
  const isScalable = Boolean(role?.scalable);
  return ROLE_CARDINALITIES.find(item => item.default === isDefault && item.scalable === isScalable) ?? ROLE_CARDINALITIES[0];
}

export function pairAnchorOf(role) {
  return role?.paired === true && Array.isArray(role.after) && role.after.length === 1 ? role.after[0] : null;
}

export function pairBundleOf(role) {
  return typeof role?.paired === "string" && role.paired.trim() ? role.paired.trim() : null;
}

export function roleOrdinal(templateId, instanceId) {
  if (!templateId || !instanceId) return null;
  if (instanceId === templateId) return 1;
  if (!instanceId.startsWith(`${templateId}-`)) return null;
  const suffix = instanceId.slice(templateId.length + 1);
  if (!/^[1-9]\d*$/.test(suffix)) return null;
  return Number(suffix);
}

export function roleLiveInstances(role, liveIds) {
  const out = [];
  for (const id of liveIds) {
    const ord = roleOrdinal(role.id, id);
    if (ord !== null && (ord === 1 || role.scalable)) out.push({ id, ord });
  }
  return out.sort((a, b) => a.ord - b.ord);
}

export function nextScaledRoleId(role, liveIds) {
  const live = roleLiveInstances(role, liveIds);
  if (!live.length) return role.id;
  if (!role.scalable || live.length >= MAX_ROLE_INSTANCES) return null;
  return `${role.id}-${live.at(-1).ord + 1}`;
}

function parseLast(value) {
  if (typeof value !== "string") return null;
  const [kind, to, ...summary] = value.split("|");
  return kind && to && summary.length ? { kind, to, summary: summary.join("|") } : null;
}

function parseTask(value) {
  if (typeof value !== "string") return null;
  const [from, kind, ...summary] = value.split("|");
  return from && kind && summary.length ? { from, kind, summary: summary.join("|") } : null;
}

const GENERIC_AGENT_NAME_RE = /^(claude\s*code|claude|codex|pi(?:-bolt)?|antigravity|agy|opencode|terminal|shell)$/i;

function isGenericAgentName(name, prog = "", progKey = "") {
  const s = String(name ?? "").trim();
  if (!s) return true;
  const low = s.toLowerCase();
  if (prog && low === String(prog).toLowerCase()) return true;
  if (progKey && low === String(progKey).toLowerCase()) return true;
  return GENERIC_AGENT_NAME_RE.test(s);
}

// Extract a meaningful live terminal title (e.g. Claude's active task title), ignoring boilerplate
// titles such as program names, paths, addresses, or default "π - <folder>" headers.
function liveTitle(terminal, pane = null) {
  const check = raw => {
    if (typeof raw !== "string" || !raw.trim()) return null;
    const stripped = raw.replace(/^[^\p{L}\p{N}\p{Ps}\p{Pi}]+/u, "").replace(/^\[ [!.] \] /, "").trim();
    const cwd = terminal?.foreground?.cwd ?? terminal?.cwd ?? pane?.cwd ?? "";
    const folder = cwd ? cwd.replace(/[\\/]+$/, "").split(/[\\/]/).pop() : "";
    const prog = pane?.program?.name ?? terminal?.program?.name ?? "";
    const key = pane?.program?.key ?? terminal?.program?.key ?? "";
    if (!stripped || stripped === terminal?.address || stripped === pane?.terminal || stripped === terminal?.name) return null;
    if (isGenericAgentName(stripped, prog, key)) return null;
    if (/^[~/]|^[A-Za-z]:\\/.test(raw.replace(/^[^\p{L}\p{N}~/]+/u, "")) || stripped.includes("@")) return null;
    if (folder && (stripped === folder || stripped === `π - ${folder}` || stripped === `- ${folder}` || stripped.endsWith(` - ${folder}`))) return null;
    return stripped;
  };
  return check(pane?.title) ?? check(terminal?.title);
}

/** Build fast pane-by-terminal and tab-by-id lookup maps from Herdr spaces() and panes(). */
export function buildTabLookup(allSpaces = [], allPanes = []) {
  const tabById = new Map();
  for (const sp of allSpaces ?? []) {
    for (const tab of sp?.tabs ?? []) if (tab?.id) tabById.set(tab.id, tab);
  }
  const paneByTerm = new Map();
  for (const pane of allPanes ?? []) {
    if (pane?.terminal) paneByTerm.set(pane.terminal, pane);
  }
  return { tabById, paneByTerm };
}

/**
 * Display name for a terminal matching Herdr's tab bar (hj-tabs): explicit user-given tab name
 * first, then the agent's live task title when tabbed or generically named (e.g. "claudeCode",
 * "antigravity"), falling back to a custom terminal name or program name.
 */
export function terminalDisplayName(terminal, { spaces = null, panes = null, paneByTerm = null, tabById = null } = {}) {
  if (!terminal) return "";
  let pMap = paneByTerm, tMap = tabById;
  if ((!pMap || !tMap) && (spaces || panes)) {
    const built = buildTabLookup(spaces ?? [], panes ?? []);
    pMap ??= built.paneByTerm;
    tMap ??= built.tabById;
  }
  const pane = terminal.address ? pMap?.get(terminal.address) : null;
  const tab = pane?.tab ? tMap?.get(pane.tab) : null;
  const prog = pane?.program?.name ?? terminal.program?.name ?? "";
  const progKey = String(pane?.program?.key ?? terminal.program?.key ?? "").toLowerCase();
  const isAgent = Boolean(pane?.program?.agent || terminal.program?.agent || KNOWN_AGENT_RE.test(progKey || prog));
  if (tab?.named && tab.name && tab.name !== prog && !isGenericAgentName(tab.name, prog, progKey)) {
    return tab.name;
  }
  if (isAgent) {
    const live = liveTitle(terminal, pane);
    if (live && (tab || isGenericAgentName(terminal.name, prog, progKey))) return live;
  }
  if (!isGenericAgentName(terminal.name, prog, progKey)) return terminal.name;
  if (tab?.named && tab.name) return tab.name;
  return terminal.name || prog || "";
}

export function roleActivity(entry) {
  const busy = entry.status === "working" || entry.status === "blocked";
  const incoming = entry.task ? `← ${entry.task.from}: ${entry.task.summary}` : null;
  const outgoing = entry.last ? `${entry.last.kind} → ${entry.last.to}: ${entry.last.summary}` : null;
  if (busy) return incoming ?? entry.title ?? outgoing ?? null;
  return outgoing ?? incoming ?? null;
}

export function findAfterCycle(roles = []) {
  const nonVerify = new Map();
  for (const role of roles) {
    const id = typeof role?.id === "string" ? role.id.trim() : "";
    if (!id || role.verify) continue;
    nonVerify.set(id, Array.isArray(role.after) ? role.after : []);
  }
  const state = new Map();
  const stack = [];
  function dfs(id) {
    state.set(id, 1);
    stack.push(id);
    for (const dep of nonVerify.get(id) ?? []) {
      if (!nonVerify.has(dep)) continue;
      if (state.get(dep) === 1) return [...stack.slice(stack.indexOf(dep)), dep];
      if (!state.get(dep)) {
        const hit = dfs(dep);
        if (hit) return hit;
      }
    }
    stack.pop();
    state.set(id, 2);
    return null;
  }
  for (const id of nonVerify.keys()) {
    if (!state.get(id)) {
      const hit = dfs(id);
      if (hit) return hit;
    }
  }
  return null;
}

export function wouldCreateAfterCycle(roles = [], roleId, targetId) {
  const id = String(roleId ?? "").trim();
  const target = String(targetId ?? "").trim();
  if (!id || !target || id === target) return true;
  const simulated = roles.map(r => {
    const rid = String(r?.id ?? "").trim();
    if (rid !== id) return r;
    const prev = Array.isArray(r.after) ? r.after : [];
    return { ...r, after: prev.includes(target) ? prev : [...prev, target] };
  });
  return Boolean(findAfterCycle(simulated));
}

// Mirrors hc-team's isReportRole: the CLI hands a live report role every finished slice.
export const isReportRole = role => Boolean(role) && !role.verify && (role.route === "report" || String(role.id ?? "").trim() === "reporter");

// Mirrors hc-team's defaultWorkflow (the CLI applies it to the launched roles): read-only roles that
// no `after`, review, or bundle connects form the analysis stage, in preset order. New work starts at
// the first (`head`), or the stage follows a read-only pipeline lead; each passes its result to the
// next, and the last returns to the PO, who splits it into slices for the `entry` roles.
export function describeIntake(roles = []) {
  const g = presetRoleGraph(roles);
  const work = g.workRoles.filter(r => !isReportRole(r));
  const intake = work.filter(r => {
    const id = r.id.trim();
    return r.readOnly && !r.adhoc && !r.paired && !g.upstreamOf(id).length && !g.downstreamOf(id).length && !g.reviewersOf(id).length;
  }).map(r => r.id.trim());
  const rest = work.filter(r => !intake.includes(r.id.trim()));
  const roots = rest.filter(r => !g.upstreamOf(r.id.trim()).length).map(r => r.id.trim());
  const leads = roots.filter(id => g.byId.get(id)?.readOnly && g.downstreamOf(id).length > 0);
  return {
    intake,
    head: intake.length && !leads.length ? intake[0] : null,
    leads,
    entry: roots,
    afterOf: id => (intake.indexOf(id) > 0 ? [intake[intake.indexOf(id) - 1]] : intake[0] === id ? leads : []),
  };
}

export function describeFlow(roles = []) {
  const clean = (roles ?? []).filter(r => r && typeof r.id === "string" && r.id.trim());
  const byId = new Map(clean.map(r => [r.id.trim(), r]));
  const allIds = new Set(byId.keys());
  const eff = role => (role?.after ?? []).filter(id => allIds.has(id) && id !== role.id.trim());
  const errors = [];
  const cycle = findAfterCycle(clean);
  if (cycle) errors.push(`순환: ${cycle.join(" → ")}`);
  for (const r of clean) {
    for (const dep of r.after ?? []) {
      const target = byId.get(dep);
      if (target?.verify) errors.push(`${r.id.trim()}: 검토 역할(${dep})은 이어받기/검토 대상이 될 수 없습니다`);
    }
    if (r.paired === true) {
      const afterList = eff(r);
      if (!r.scalable) errors.push(`${r.id.trim()}: 1:1 짝 역할은 scalable(1~N/0~N)이어야 합니다`);
      if (afterList.length !== 1) errors.push(`${r.id.trim()}: 1:1 짝 역할은 선행/검토 대상을 정확히 1개 지정해야 합니다`);
      else if (!byId.get(afterList[0])?.scalable) errors.push(`${r.id.trim()}: 1:1 짝 대상(${afterList[0]})도 scalable(1~N/0~N)이어야 합니다`);
    } else if (pairBundleOf(r)) {
      const bundle = pairBundleOf(r);
      if (!r.scalable) errors.push(`${r.id.trim()}: 1:1 묶음(${bundle}) 역할은 scalable(1~N/0~N)이어야 합니다`);
      if (clean.filter(x => pairBundleOf(x) === bundle).length < 2) {
        errors.push(`${r.id.trim()}: 1:1 묶음(${bundle})은 2개 이상 역할이 함께 지정해야 합니다`);
      }
    }
  }
  const workRoles = clean.filter(r => !r.verify && !isReportRole(r));
  const reporters = clean.filter(isReportRole).map(r => ({ id: r.id.trim(), default: r.default !== false }));
  const reviewersOf = id => {
    const spec = byId.get(id);
    return clean
      .filter(r => r.verify && r.id.trim() !== id)
      .filter(r => {
        const list = eff(r);
        return list.length > 0 ? list.includes(id) : !spec?.readOnly;
      })
      .map(r => ({ id: r.id.trim(), default: r.default !== false, paired: Boolean(r.paired) }));
  };
  const takersOf = id => workRoles
    .filter(r => r.id.trim() !== id && eff(r).includes(id))
    .map(r => r.id.trim());
  const hasUpstream = id => eff(byId.get(id)).some(dep => !byId.get(dep)?.verify);
  const chains = [];
  const loose = [];
  const roots = workRoles.filter(r => !hasUpstream(r.id.trim()));
  const visited = new Set();
  const formatStep = (id, revs) => {
    if (!revs.length) return id;
    const spec = byId.get(id);
    const labels = revs.map(r => (r.paired ? `1:1 ${r.id}` : spec?.scalable ? `N:1 ${r.id}` : r.id));
    return `${id} [${labels.join(" · ")}]`;
  };

  function walk(id, steps, pathSet) {
    visited.add(id);
    const spec = byId.get(id);
    const revs = reviewersOf(id);
    const nexts = takersOf(id).filter(n => !pathSet.has(n));
    const arrow = revs.length ? "✓→" : "→";
    const step = { id, default: spec?.default !== false, reviewers: revs, arrow: nexts.length ? arrow : null };
    const nextSteps = [...steps, step];
    if (!nexts.length) {
      if (steps.length > 0 || revs.length > 0) {
        const text = nextSteps.map((s, i) => `${formatStep(s.id, s.reviewers)}${i < nextSteps.length - 1 ? ` ${s.arrow} ` : ""}`).join("");
        chains.push({ text, steps: nextSteps });
      } else {
        loose.push({ id, default: spec?.default !== false });
      }
      return;
    }
    const nextPath = new Set(pathSet);
    nextPath.add(id);
    for (const nxt of nexts) walk(nxt, nextSteps, nextPath);
  }
  for (const r of roots) walk(r.id.trim(), [], new Set());
  for (const r of workRoles) if (!visited.has(r.id.trim())) walk(r.id.trim(), [], new Set());
  const stage = describeIntake(clean);
  const intake = {
    head: stage.head,
    leads: stage.leads,
    steps: stage.intake.map((id, i) => ({ id, default: byId.get(id)?.default !== false, reviewers: [], arrow: i < stage.intake.length - 1 ? "→" : null })),
  };
  return { chains, loose: loose.filter(l => !stage.intake.includes(l.id)), intake, reporters, errors };
}

export function describeRoleFlowSentence(role, roles = []) {
  const id = String(role?.id ?? "").trim() || "(역할)";
  const clean = (roles ?? []).filter(r => r && typeof r.id === "string" && r.id.trim());
  const byId = new Map(clean.map(r => [r.id.trim(), r]));
  const allIds = new Set(byId.keys());
  const eff = r => (r?.after ?? []).filter(x => allIds.has(x) && x !== r.id.trim());
  if (isReportRole(role)) {
    return "끝난 슬라이스(검토 통과 또는 검토 없는 ready)를 자동으로 받아 run 보고서를 갱신하고 링크를 PO에 돌려줍니다.";
  }
  if (role?.verify) {
    const targets = eff(role).filter(x => !byId.get(x)?.verify);
    if (role.paired && targets.length === 1) {
      return `${targets[0]}와 1:1 짝: ${targets[0]}-k가 ready하면 짝인 ${id}-k가 diff·프리뷰·산출물을 전담 받아 pass/fail 판정합니다.`;
    }
    if (!targets.length) {
      const hasScalable = clean.some(r => !r.verify && !r.readOnly && r.scalable);
      return hasScalable
        ? "모든 쓰기 역할(인스턴스 전체)을 N:1로 공통 검토해 pass/fail 판정합니다."
        : "모든 쓰기 역할이 ready하면 diff·프리뷰를 자동으로 받아 pass/fail 판정합니다.";
    }
    const anyScalable = targets.some(t => byId.get(t)?.scalable);
    return anyScalable
      ? `${targets.join(", ")}의 모든 인스턴스를 N:1로 공통 검토해 pass/fail 판정합니다.`
      : `${targets.join(", ")}가 ready하면 diff·프리뷰·산출물을 자동으로 받아 pass/fail 판정합니다.`;
  }
  const ups = eff(role).filter(x => !byId.get(x)?.verify);
  if (role?.paired === true && ups.length === 1) {
    return `${ups[0]}와 1:1 짝: ${ups[0]}-k의 결과를 짝인 ${id}-k가 전담 이어받습니다.`;
  }
  const bundle = pairBundleOf(role);
  if (bundle) {
    const peers = clean.filter(r => r.id.trim() !== id && pairBundleOf(r) === bundle).map(r => r.id.trim());
    if (peers.length) {
      return `${bundle} 묶음(${peers.join(", ")})과 선후 없이 1:1 동반 복제되어 같은 번호끼리 협업합니다.`;
    }
  }
  const revs = clean.filter(r => r.verify && r.id.trim() !== id && (() => {
    const list = eff(r);
    return list.length > 0 ? list.includes(id) : !role?.readOnly;
  })()).map(r => r.id.trim());
  const downs = clean.filter(r => !r.verify && !isReportRole(r) && r.id.trim() !== id && eff(r).includes(id)).map(r => r.id.trim());
  const stage = describeIntake(clean);
  const at = stage.intake.indexOf(id);
  if (at >= 0) {
    const from = at > 0 ? `${stage.intake[at - 1]} ready → ${id}` : stage.head ? `새 작업 → ${id} (가장 먼저)` : `${stage.leads.join(", ")} ready → ${id}`;
    const next = at < stage.intake.length - 1
      ? `${stage.intake[at + 1]} 이어받기`
      : stage.head ? "PO가 결과를 슬라이스로 나눠 작업 역할에 보냄" : "PO에게 결과 전달";
    return `분석 단계: ${from} → ${next}`;
  }
  if (!ups.length && !revs.length && !downs.length) {
    return stage.head && !role?.verify
      ? `${stage.intake.join(" → ")} 분석 뒤 PO가 나눈 슬라이스를 받아 일합니다`
      : "PO가 보내는 슬라이스를 받아 일합니다 (이어받는 역할 없음)";
  }
  const parts = [];
  if (ups.length) {
    const upParts = ups.map(u => {
      const upRevs = clean.filter(r => r.verify && r.id.trim() !== u && (() => {
        const list = eff(r);
        return list.length > 0 ? list.includes(u) : !byId.get(u)?.readOnly;
      })()).map(r => r.id.trim());
      return upRevs.length ? `${u} (${upRevs.join("·")} 통과)` : `${u} ready`;
    });
    parts.push(`${upParts.join(", ")} → ${id}`);
  } else if (stage.head && stage.entry.includes(id)) {
    parts.push(`${stage.intake.join(" → ")} 분석 → PO 분할 → ${id}`);
  } else {
    parts.push(`PO → ${id}`);
  }
  if (revs.length) parts.push(`${revs.join("·")} 검토`);
  if (downs.length) parts.push(`${downs.join(", ")} 이어받기`);
  return parts.join(" → ");
}

// Flow-diagram adapters: plain { nodes, edges, groups } graphs for herdr/lib/flow-layout.js.
// model.js never imports the lib (the repo's hj-team folder has no copy of it); main.js renders.
export const FLOW_PO = "__po__";
const STALL_MS = 120000;

function presetRoleGraph(roles = []) {
  const clean = (roles ?? []).filter(r => r && typeof r.id === "string" && r.id.trim());
  const byId = new Map(clean.map(r => [r.id.trim(), r]));
  const allIds = new Set(byId.keys());
  const eff = role => (role?.after ?? []).filter(id => allIds.has(id) && id !== role.id.trim());
  const workRoles = clean.filter(r => !r.verify);
  const verifyRoles = clean.filter(r => r.verify);
  const reviewersOf = id => {
    const spec = byId.get(id);
    return verifyRoles.filter(r => {
      const list = eff(r);
      return list.length > 0 ? list.includes(id) : !spec?.readOnly;
    }).map(r => r.id.trim());
  };
  const reviewedBy = rev => {
    const list = eff(rev).filter(id => !byId.get(id)?.verify);
    if (list.length > 0) return list;
    return workRoles.filter(w => !w.readOnly).map(w => w.id.trim());
  };
  const upstreamOf = id => eff(byId.get(id)).filter(dep => !byId.get(dep)?.verify);
  const downstreamOf = id => workRoles.filter(w => !isReportRole(w) && w.id.trim() !== id && upstreamOf(w.id.trim()).includes(id)).map(w => w.id.trim());
  return { clean, byId, workRoles, verifyRoles, reviewersOf, reviewedBy, upstreamOf, downstreamOf };
}

function presetFlowErrors(clean, byId) {
  const errors = [];
  const cycle = findAfterCycle(clean);
  if (cycle) errors.push(`순환 연결: ${cycle.join(" → ")}`);
  for (const r of clean) {
    for (const dep of r.after ?? []) {
      if (byId.get(dep)?.verify) errors.push(`${r.id.trim()}: 검토 역할(${dep})은 선행 대상이 될 수 없습니다`);
    }
    if (r.paired === true) {
      const deps = (r.after ?? []).filter(id => byId.has(id) && id !== r.id.trim());
      if (!r.scalable) errors.push(`${r.id.trim()}: 1:1 짝 역할은 scalable이어야 합니다`);
      if (deps.length !== 1) errors.push(`${r.id.trim()}: 1:1 짝 역할은 선행/검토 대상을 1개 지정해야 합니다`);
      else if (!byId.get(deps[0])?.scalable) errors.push(`${r.id.trim()}: 1:1 짝 대상(${deps[0]})도 scalable이어야 합니다`);
    } else if (pairBundleOf(r)) {
      const bundle = pairBundleOf(r);
      if (!r.scalable) errors.push(`${r.id.trim()}: 1:1 묶음(${bundle}) 역할은 scalable이어야 합니다`);
      if (clean.filter(x => pairBundleOf(x) === bundle).length < 2) {
        errors.push(`${r.id.trim()}: 1:1 묶음(${bundle})은 2개 이상 역할이 함께 지정해야 합니다`);
      }
    }
  }
  return errors;
}

function derivePairedChains(roles = []) {
  const clean = (roles ?? []).filter(r => r && typeof r.id === "string" && r.id.trim());
  const byId = new Map(clean.map(r => [r.id.trim(), r]));
  const validAnchor = r => {
    const a = pairAnchorOf(r);
    if (!a || a === r.id.trim() || !byId.has(a)) return null;
    if (!r.scalable || !byId.get(a)?.scalable) return null;
    return a;
  };
  const childrenByAnchor = new Map();
  const rootCache = new Map();
  const rootOf = id => {
    if (rootCache.has(id)) return rootCache.get(id);
    const seen = new Set();
    let cur = id;
    while (cur && !seen.has(cur)) {
      seen.add(cur);
      const a = validAnchor(byId.get(cur));
      if (!a) break;
      cur = a;
    }
    rootCache.set(id, cur);
    return cur;
  };
  for (const r of clean) {
    const a = validAnchor(r);
    if (!a) continue;
    // Skip cycles in paired links.
    const seen = new Set([r.id.trim()]);
    let cur = a, cyclic = false;
    while (cur) {
      if (seen.has(cur)) { cyclic = true; break; }
      seen.add(cur);
      cur = validAnchor(byId.get(cur));
    }
    if (cyclic) continue;
    if (!childrenByAnchor.has(a)) childrenByAnchor.set(a, []);
    childrenByAnchor.get(a).push(r.id.trim());
  }
  const chains = [];
  const chainOf = new Map();
  for (const r of clean) {
    const id = r.id.trim();
    if (validAnchor(r) || !childrenByAnchor.has(id)) continue;
    // 2D stage assignment: horizontal columns = sequential stages, same column = parallel partners.
    const members = [];
    const visited = new Set();
    const visit = (cur, col) => {
      if (visited.has(cur)) return;
      visited.add(cur);
      members.push({ id: cur, laneCol: col });
      const kids = childrenByAnchor.get(cur) ?? [];
      const verifyKids = kids.filter(k => byId.get(k)?.verify);
      const takeKids = kids.filter(k => !byId.get(k)?.verify);
      for (const k of verifyKids) visit(k, col + 1);
      const nextCol = verifyKids.length > 0 ? col + 2 : col + 1;
      for (const k of takeKids) visit(k, nextCol);
    };
    visit(id, 0);
    if (members.length < 2) continue;
    const memberIds = members.map(m => m.id);
    const colOf = new Map(members.map(m => [m.id, m.laneCol]));
    const chain = { rootId: id, memberIds, members, colOf };
    chains.push(chain);
    members.forEach((m, index) => chainOf.set(m.id, { ...chain, index, laneCol: m.laneCol }));
  }
  return { chains, chainOf, rootOf };
}

function derivePeerBundles(roles = []) {
  const clean = (roles ?? []).filter(r => r && typeof r.id === "string" && r.id.trim());
  const byBundle = new Map();
  for (const r of clean) {
    const b = pairBundleOf(r);
    if (!b || !r.scalable) continue;
    if (!byBundle.has(b)) byBundle.set(b, []);
    byBundle.get(b).push(r.id.trim());
  }
  const bundles = [];
  const bundleOf = new Map();
  for (const [bundleId, memberIds] of byBundle.entries()) {
    if (memberIds.length < 2) continue;
    const entry = { bundleId, rootId: memberIds[0], memberIds };
    bundles.push(entry);
    memberIds.forEach((id, index) => bundleOf.set(id, { ...entry, index }));
  }
  return { bundles, bundleOf };
}

/** Launch units in preset order: a flow 1:1 group (paired chain or peer bundle, merged when they share a role) launches as one, every other role alone. */
export function roleLaunchUnits(roles = []) {
  const clean = (roles ?? []).filter(r => r && typeof r.id === "string" && r.id.trim());
  const groupOf = new Map();
  const join = ids => {
    const merged = new Set(ids.flatMap(id => [...(groupOf.get(id) ?? [id])]));
    for (const id of merged) groupOf.set(id, merged);
  };
  for (const chain of derivePairedChains(clean).chains) join(chain.memberIds);
  for (const bundle of derivePeerBundles(clean).bundles) join(bundle.memberIds);
  const units = [];
  const placed = new Set();
  for (const role of clean) {
    if (placed.has(role.id.trim())) continue;
    const group = groupOf.get(role.id.trim());
    const members = group ? clean.filter(r => group.has(r.id.trim())) : [role];
    for (const r of members) placed.add(r.id.trim());
    units.push({ ids: members.map(r => r.id.trim()), roles: members });
  }
  return units;
}

/** A preset's static flow: PO pill, work/scalable lanes and peer bundles in `after` columns, shared reviewers below, direct roles last. */
export function presetToFlowGraph(preset) {
  const g = presetRoleGraph(preset?.roles ?? []);
  const errors = presetFlowErrors(g.clean, g.byId);
  const paired = derivePairedChains(g.clean);
  const peerBundles = derivePeerBundles(g.clean);
  const isPipeline = id => g.upstreamOf(id).length > 0 || g.downstreamOf(id).length > 0 || g.reviewersOf(id).length > 0 || paired.chainOf.has(id) || peerBundles.bundleOf.has(id);
  const nodes = [{ id: FLOW_PO, w: 72, h: 32, band: 0, rank: 0, data: { kind: "po" } }];
  const edges = [];
  const lanes = [];
  const seen = new Set([FLOW_PO]);
  const add = (id, node) => {
    if (seen.has(id)) return false;
    seen.add(id);
    nodes.push({ id, ...node });
    return true;
  };
  const stage = describeIntake(g.clean);
  const inStage = new Set(stage.intake);
  const lastStage = stage.head ? stage.intake.at(-1) : null;
  const reporters = g.workRoles.filter(isReportRole);
  const pipeline = g.workRoles.filter(r => !isReportRole(r) && !inStage.has(r.id.trim()) && isPipeline(r.id.trim()));
  const loose = g.workRoles.filter(r => !isReportRole(r) && !inStage.has(r.id.trim()) && !isPipeline(r.id.trim()));
  const chainByRoot = new Map(paired.chains.map(ch => [ch.rootId, ch]));
  const bundleByRoot = new Map(peerBundles.bundles.map(b => [b.rootId, b]));
  for (const role of pipeline) {
    const id = role.id.trim();
    if (seen.has(id)) continue;
    const ch = chainByRoot.get(id);
    const pb = bundleByRoot.get(id);
    if (pb) {
      const members = pb.memberIds.map(mid => g.byId.get(mid)).filter(Boolean);
      const allOptional = members.every(m => m.default === false);
      const tabLabel = allOptional ? "0~N" : "1~N";
      const laneId = `bundle:${pb.bundleId}`;
      lanes.push({
        id: laneId, kind: "bundle", label: tabLabel, stack: true, stackDashed: allOptional,
        data: { label: tabLabel, kind: "bundle", bundle: pb.bundleId, stackDashed: allOptional },
      });
      for (const mRole of members) {
        const mid = mRole.id.trim();
        add(mid, {
          band: 0, rank: 1, lane: laneId, stack: true,
          data: {
            kind: mRole.verify ? "verify" : (mRole.readOnly ? "artifact" : "work"),
            role: mRole,
            bundle: pb.bundleId,
            dedicated: Boolean(mRole.verify),
            sharedN1: false,
            manyToMany: false,
          },
        });
      }
    } else if (ch) {
      const rootCard = roleCardinality(role);
      lanes.push({
        id: ch.rootId, kind: "dock",
        label: rootCard.label,
        stack: true,
        stackDashed: role.default === false,
        data: { label: rootCard.label, kind: "dock", rootId: ch.rootId, stackDashed: role.default === false },
      });
      for (const m of ch.members) {
        const mRole = g.byId.get(m.id);
        if (!mRole) continue;
        add(m.id, {
          band: 0, rank: 1, lane: ch.rootId, laneCol: m.laneCol, stack: true,
          data: {
            kind: mRole.verify ? "verify" : (mRole.readOnly ? "artifact" : "work"),
            role: mRole,
            laneRoot: ch.rootId,
            dedicated: Boolean(mRole.verify && mRole.paired === true),
            sharedN1: false,
            manyToMany: false,
          },
        });
      }
    } else if (!paired.chainOf.has(id) && !peerBundles.bundleOf.has(id)) {
      if (role.scalable) {
        // Unified visual grammar: every scalable band-0 unit uses the exact same left 1~N / 0~N tab + stacked sheets.
        const card = roleCardinality(role);
        lanes.push({
          id, kind: "dock",
          label: card.label,
          stack: true,
          stackDashed: role.default === false,
          data: { label: card.label, kind: "dock", rootId: id, stackDashed: role.default === false },
        });
        add(id, {
          band: 0, rank: 1, lane: id, laneCol: 0, stack: true,
          data: { kind: role.readOnly ? "artifact" : "work", role, laneRoot: id },
        });
      } else {
        add(id, {
          band: 0, rank: 1,
          data: { kind: role.readOnly ? "artifact" : "work", role },
        });
      }
    }
  }
  // Analysis roles are band-0 stages: PO → head → … → last, whose result the PO splits for the writers.
  for (const id of stage.intake) {
    const role = g.byId.get(id);
    add(id, { band: 0, rank: 1, ...(role.scalable ? { stack: true } : {}), data: { kind: "intake", role } });
  }
  for (const role of g.verifyRoles) {
    const id = role.id.trim();
    if (seen.has(id)) continue;
    const targets = g.reviewedBy(role).filter(t => seen.has(t));
    const anyScalableTarget = targets.some(t => g.byId.get(t)?.scalable);
    add(id, {
      band: 1, alignTo: targets,
      ...(role.scalable ? { stack: true } : {}),
      data: {
        kind: "verify",
        role,
        dedicated: false,
        sharedN1: !role.paired && anyScalableTarget,
        manyToMany: !role.paired && Boolean(role.scalable) && anyScalableTarget,
      },
    });
  }
  for (const role of loose) {
    add(role.id.trim(), {
      band: 2,
      ...(role.scalable ? { stack: true } : {}),
      data: { kind: "loose", role },
    });
  }
  for (const role of reporters) {
    add(role.id.trim(), { band: 2, data: { kind: "report", role } });
  }
  const inPipeline = new Set(pipeline.map(r => r.id.trim()));
  for (const role of pipeline) {
    const id = role.id.trim();
    const ups = g.upstreamOf(id).filter(u => inPipeline.has(u));
    const inBundle = peerBundles.bundleOf.has(id);
    if (!ups.length && lastStage) {
      edges.push({
        id: `split>${lastStage}>${id}`, from: lastStage, to: id,
        data: { kind: "split", label: inBundle ? null : "PO가 나눠 보냄", noPill: inBundle },
      });
    } else if (!ups.length) {
      edges.push({
        id: `po>${id}`, from: FLOW_PO, to: id,
        data: { kind: "dispatch", label: inBundle ? null : "슬라이스", noPill: inBundle },
      });
    }
    for (const down of g.downstreamOf(id).filter(d => inPipeline.has(d))) {
      const gated = g.reviewersOf(id).length > 0;
      const downSpec = g.byId.get(down);
      const label = downSpec?.paired === true
        ? (gated ? "1:1 통과 ✓" : "1:1 즉시")
        : (gated ? "검토 통과 ✓" : "ready 즉시");
      edges.push({
        id: `take>${id}>${down}`, from: id, to: down,
        data: { kind: gated ? "gated" : "takeover", paired: Boolean(downSpec?.paired), label },
      });
    }
  }
  for (const rev of g.verifyRoles) {
    const rid = rev.id.trim();
    for (const target of g.reviewedBy(rev).filter(t => inPipeline.has(t))) {
      const targetSpec = g.byId.get(target);
      const label = rev.paired
        ? "1:1 검토"
        : targetSpec?.scalable ? "N:1 검토" : (targetSpec?.readOnly ? "ready · 산출물" : "ready");
      edges.push({
        id: `rev>${target}>${rid}`, from: target, to: rid,
        data: { kind: "review", paired: Boolean(rev.paired), label },
      });
    }
  }
  stage.intake.forEach((id, i) => {
    if (i === 0 && stage.head) {
      edges.push({ id: `po>${id}`, from: FLOW_PO, to: id, data: { kind: "intake", label: "새 작업 먼저" } });
    }
    for (const from of stage.afterOf(id)) {
      const gated = g.reviewersOf(from).length > 0;
      edges.push({ id: `take>${from}>${id}`, from, to: id, data: { kind: "intake", label: gated ? "검토 통과 ✓" : "ready 즉시" } });
    }
  });
  for (const role of loose) {
    const id = role.id.trim();
    edges.push(lastStage
      ? { id: `split>${lastStage}>${id}`, from: lastStage, to: id, rank: false, data: { kind: "split", label: "PO가 나눠 보냄" } }
      : { id: `manual>${id}`, from: FLOW_PO, to: id, rank: false, data: { kind: "manual", label: "슬라이스" } });
  }
  for (const role of reporters) {
    const id = role.id.trim();
    edges.push({
      id: `report>${id}`, from: FLOW_PO, to: id,
      rank: false, data: { kind: "report", label: "끝난 슬라이스 자동 보고" },
    });
  }
  return { nodes, edges, groups: [], lanes, errors };
}

const lookup = (store, key) => (store instanceof Map ? store.get(key) : store?.[key]);
const termStatus = status => (status === "working" || status === "blocked" || status === "done" ? status : "idle");
const segmentOf = phase => ({ done: "done", active: "live", reviewing: "live", fixing: "fail", "needs-human": "need" }[phase] ?? "todo");
const sliceTag = slice => (slice.round ? `${slice.id} r${slice.round}` : slice.id);
const EDGE_RANK = { fail: 0, review: 1, active: 2, queued: 3 };
const SHELL_NAMES = new Set(["sh", "bash", "zsh", "fish", "dash", "ksh", "tcsh", "csh", "login"]);
const RUNTIME_WRAPPERS = new Set(["node", "bun", "deno", "python", "python3", "ruby", "uv", "npx", "bunx"]);
const KNOWN_AGENT_RE = /^(claude|codex|pi|antigravity|agy)$/i;
const PROVIDER_TOKEN_RE = /^(openai|anthropic|google|vertex|bedrock|openrouter)$/i;
const EFFORT_TOKEN_RE = /^(minimal|low|medium|high|xhigh|max)$/i;

/** Split a described harness into compact model text and a standalone effort tag so effort never clips. */
export function splitModelEffort(harness) {
  if (!harness || harness.error) return { model: harness?.error ? "route?" : "", effort: "" };
  const raw = String(harness.model || "").split(" · ").map(s => s.trim()).filter(Boolean)
    .filter(p => !PROVIDER_TOKEN_RE.test(p));
  let effort = "";
  const rest = [];
  for (const tok of raw) {
    if (!effort && EFFORT_TOKEN_RE.test(tok)) effort = tok.toLowerCase();
    else rest.push(tok);
  }
  return { model: rest.join(" · ") || harness.name || "", effort };
}

/** Extract a preview/service URL passively from terminal labels, title, or port flags. */
export function extractTerminalUrl(term) {
  if (!term || typeof term !== "object") return null;
  const labels = term.labels;
  if (typeof labels?.["hj.url"] === "string" && labels["hj.url"].trim()) return labels["hj.url"].trim();
  if (typeof labels?.["hj.urls"] === "string" && labels["hj.urls"].trim()) {
    const first = labels["hj.urls"].split(/[\s,]+/).find(u => /^https?:\/\//i.test(u));
    if (first) return first;
  }
  if (typeof term.title === "string") {
    const m = /https?:\/\/[^\s)"'<>]+/i.exec(term.title);
    if (m) return m[0];
  }
  for (const argv of [term.foreground?.argv, term.argv]) {
    if (!Array.isArray(argv)) continue;
    for (let i = 0; i < argv.length; i++) {
      const a = String(argv[i] ?? "");
      if ((a === "--port" || a === "-p") && /^\d{2,5}$/.test(String(argv[i + 1] ?? ""))) {
        return `http://localhost:${argv[i + 1]}`;
      }
      const pm = /^(?:--port=|-p=|PORT=)(\d{2,5})$/.exec(a);
      if (pm) return `http://localhost:${pm[1]}`;
    }
  }
  return null;
}

function unwrapCommand(argv) {
  if (!Array.isArray(argv) || !argv.length) return [];
  let cmd = argv.map(x => String(x ?? "")).filter(Boolean);
  for (let depth = 0; depth < 4 && cmd.length; depth++) {
    const base = cmd[0].split(/[\\/]/).pop().replace(/^-/, "");
    if (base === "env") {
      let i = 1;
      while (i < cmd.length && (cmd[i] === "-S" || cmd[i] === "-i" || cmd[i] === "--" || /^[A-Za-z_][A-Za-z0-9_]*=/.test(cmd[i]) || (cmd[i] === "-u" && ++i))) i++;
      cmd = cmd.slice(i);
      continue;
    }
    if (SHELL_NAMES.has(base)) {
      const cIdx = cmd.findIndex((tok, i) => i > 0 && /^-[a-zA-Z]*c$/.test(tok));
      if (cIdx !== -1 && cmd[cIdx + 1]) {
        const script = cmd[cIdx + 1].trim();
        if (/\bexec\s+["']?\$@["']?/.test(script) && cmd.length > cIdx + 3) {
          cmd = cmd.slice(cIdx + 3);
          continue;
        }
        const parsed = parseCommandInput(script);
        if (parsed.length && parsed[0] !== "exec") {
          cmd = parsed;
          continue;
        }
        if (parsed[0] === "exec" && parsed.length > 1) {
          cmd = parsed.slice(1);
          continue;
        }
      }
      break;
    }
    if (RUNTIME_WRAPPERS.has(base) && cmd.length > 1) {
      let j = 1;
      while (j < cmd.length && cmd[j].startsWith("-")) j++;
      if (j < cmd.length) {
        const target = cmd[j].split(/[\\/]/).pop().replace(/\.(?:m?js|cjs|ts|py)$/i, "");
        if (KNOWN_AGENT_RE.test(target) || target === "pi-coding-agent") {
          cmd = [target === "pi-coding-agent" ? "pi" : target, ...cmd.slice(j + 1)];
          continue;
        }
      }
      break;
    }
    break;
  }
  return cmd;
}

/** Passively infer harness, model, effort and command text from a live Herdr terminal snapshot. */
export function describeTerminalHarness(term) {
  if (!term || typeof term !== "object") return null;
  const fg = unwrapCommand(term.foreground?.argv);
  const root = unwrapCommand(term.argv);
  const isShell = cmd => !cmd.length || SHELL_NAMES.has(cmd[0].split(/[\\/]/).pop().replace(/^-/, ""));
  const fromFg = !isShell(fg) ? describeRoleCommand(fg) : null;
  const fromRoot = !isShell(root) ? describeRoleCommand(root) : null;
  // Prefer whichever argv actually carries --model/--thinking/--effort flags (e.g. Node overwrites foreground.argv).
  let chosen = [];
  let fromCmd = null;
  if (fromFg && !fromFg.error && fromFg.model) { chosen = fg; fromCmd = fromFg; }
  else if (fromRoot && !fromRoot.error && fromRoot.model) { chosen = root; fromCmd = fromRoot; }
  else if (fromFg && !fromFg.error) { chosen = fg; fromCmd = fromFg; }
  else if (fromRoot && !fromRoot.error) { chosen = root; fromCmd = fromRoot; }
  else { chosen = fg.length ? fg : root; fromCmd = chosen.length ? describeRoleCommand(chosen) : null; }
  const progKey = String(term.program?.key ?? "").toLowerCase();
  const progName = term.program?.name ?? "";
  const progMap = { claude: ["Claude", "claude"], codex: ["Codex", "codex"], pi: ["Pi", "pi"], "pi-bolt": ["Pi-Bolt", "pi"], agy: ["Antigravity", "antigravity"], antigravity: ["Antigravity", "antigravity"] };
  const cmdText = chosen.length ? [chosen[0].split(/[\\/]/).pop(), ...chosen.slice(1)].join(" ").slice(0, 120) : "";
  if (fromCmd && !fromCmd.error) {
    const knownProg = Object.hasOwn(progMap, progKey) ? progMap[progKey] : null;
    if (!fromCmd.icon && knownProg) {
      return { ...fromCmd, name: knownProg[0], icon: knownProg[1], commandText: cmdText };
    }
    return { ...fromCmd, commandText: cmdText };
  }
  if (Object.hasOwn(progMap, progKey)) {
    return { executable: progKey, name: progMap[progKey][0], icon: progMap[progKey][1], model: "", commandText: cmdText };
  }
  if (progName) {
    const lower = progName.toLowerCase();
    const known = Object.hasOwn(progMap, lower) ? progMap[lower] : null;
    return { executable: progKey || progName, name: known ? known[0] : progName, icon: known ? known[1] : null, model: "", commandText: cmdText };
  }
  return null;
}

/** Passively parse live model and effort from the bottom status bar of `hc read <addr>` output. */
export function parseTerminalFooterModel(screenText) {
  const lines = String(screenText ?? "").split(/\r?\n/).map(l => l.trim()).filter(Boolean).slice(-8);
  for (let i = lines.length - 1; i >= 0; i--) {
    const line = lines[i];
    // Pi footer: "(openai) gpt-6.2-astra • xhigh"
    const piM = /\([a-z0-9_-]+\)\s+([a-z0-9][a-z0-9._-]+)(?:\s*[•·]\s*(minimal|low|medium|high|xhigh|max))?\s*$/i.exec(line);
    if (piM) return { model: piM[1].trim(), effort: (piM[2] ?? "").toLowerCase() };
    // Antigravity footer: "... auto · Gemini 4 Neon · high"
    const agyM = /(?:^|[·•\s])((?:Gemini|Claude|GPT)[^·•\n]{2,36}?)\s*[·•]\s*(minimal|low|medium|high|xhigh|max)\s*$/i.exec(line);
    if (agyM) return { model: agyM[1].trim(), effort: agyM[2].toLowerCase() };
    // Claude Code footer: "Opus 5.5 · repo · branch" or "Opus 5.5 (1M context) · ..."
    const claudeM = /^((?:Claude\s+)?(?:Opus|Sonnet|Haiku|Fable)\s+\d+(?:\.\d+)?(?:\s*\([^)]*\))?)(?:\s*[·•]|$)/i.exec(line);
    if (claudeM) {
      const effM = /(?:effort[:\s]+|\b)(minimal|low|medium|high|xhigh|max)\b/i.exec(lines.slice(Math.max(0, i - 1), i + 2).join(" "));
      return { model: claudeM[1].trim(), effort: effM ? effM[1].toLowerCase() : "" };
    }
    // Codex / generic model IDs in footer
    const codexM = /\b(gpt-\d[a-z0-9._-]*|o[1-9][a-z0-9._-]*|claude-[a-z0-9._-]+|gemini-[a-z0-9._-]+)\b(?:\s*[(\[·•]\s*(minimal|low|medium|high|xhigh|max)[)\]]?)?/i.exec(line);
    if (codexM) return { model: codexM[1].trim(), effort: (codexM[2] ?? "").toLowerCase() };
  }
  return null;
}

function mergeProbedHarness(harness, probed) {
  if (!probed?.model) return harness;
  const modelStr = [probed.model, probed.effort].filter(Boolean).join(" · ");
  if (!harness) return { executable: "", name: probed.model, icon: null, model: modelStr, commandText: "" };
  if (harness.model) return harness;
  return { ...harness, model: modelStr };
}

function isAgentTerm(term) {
  return Boolean((term?.program?.agent || KNOWN_AGENT_RE.test(term?.program?.key || term?.program?.name || "")) && !term?.program?.shell);
}

function templateFor(templates, roleId) {
  const exact = templates.find(t => t.id === roleId);
  if (exact) return { template: exact, ord: 1 };
  for (const t of templates) {
    const ord = roleOrdinal(t.id, roleId);
    if (ord !== null && (ord === 1 || t.scalable)) return { template: t, ord };
  }
  return { template: null, ord: 1 };
}

function inferWorktreeLabel(cwd, baseCwd, worktreesByCwd, pane) {
  if (cwd) {
    const known = lookup(worktreesByCwd, cwd);
    if (known) return known;
    const m = /\/(?:\.claude\/)?\.?worktrees?\/([^/]+)/.exec(cwd);
    if (m) return m[1];
    if (baseCwd && cwd !== baseCwd) {
      const folder = cwd.replace(/[\\/]+$/, "").split(/[\\/]/).pop();
      const baseFolder = baseCwd.replace(/[\\/]+$/, "").split(/[\\/]/).pop();
      if (folder && folder !== baseFolder) {
        const rest = baseFolder && folder.startsWith(baseFolder) ? folder.slice(baseFolder.length) : "";
        return /^[._-]./.test(rest) ? rest.slice(1) : folder;
      }
    }
  }
  return pane?.branch || null;
}

/** Collect all live local non-team descendants reachable from root addresses. */
export function collectSubDescendants(rootAddrs, allTerminals = []) {
  const roots = new Set((rootAddrs ?? []).filter(Boolean));
  if (!roots.size) return [];
  const childrenByParent = new Map();
  for (const term of allTerminals ?? []) {
    if (!term || term.state !== "live" || !term.parent || term.address?.includes("/")) continue;
    if (!childrenByParent.has(term.parent)) childrenByParent.set(term.parent, []);
    childrenByParent.get(term.parent).push(term);
  }
  const out = [];
  const seen = new Set(roots);
  const queue = [...roots];
  while (queue.length) {
    const cur = queue.shift();
    for (const child of childrenByParent.get(cur) ?? []) {
      if (seen.has(child.address)) continue;
      seen.add(child.address);
      if (!child.labels?.["hc.team.run"]) out.push(child);
      queue.push(child.address);
    }
  }
  return out;
}

/**
 * Live operations map for one PO: a framed region per hc-team run (structure from the preset,
 * color from terminals and events.jsonl slices), plus a SUB-AGENTS · DIRECT region for the PO's
 * own child agents, servers and scripts. Reads only what it is given; `now` dates the "정체?" check.
 */
export function parentRunsToFlowGraph({ parent, parentTerm = null, runs = [], subAgents = [], presetsById = {}, presetsByRun = null, metasByRun = null, liveByAddr = null, probedModels = null, serversByTerminal = null, worktreesByCwd = null, paneByTerm = null, tabById = null, sliceBoards = null, endedHumanItems = [], now = Date.now() } = {}) {
  const nodes = [], edges = [], groups = [], lanes = [], dock = [], humanItems = [];
  const summary = { working: 0, need: 0, humanItems: 0, fixing: 0, idle: 0, done: 0, runs: runs.length, subAgents: subAgents.length, roles: 0 };
  const poHarness = mergeProbedHarness(describeTerminalHarness(parentTerm), parent ? lookup(probedModels, parent) : null);
  const poCwd = parentTerm?.foreground?.cwd || parentTerm?.cwd || null;
  const poPane = parent ? lookup(paneByTerm, parent) : null;
  const poWorktree = inferWorktreeLabel(poCwd, null, worktreesByCwd, poPane);
  const po = {
    id: FLOW_PO, w: 172, h: 54, band: 0, rank: 0,
    data: {
      kind: "po", address: parent ?? null, alive: Boolean(parentTerm), status: parentTerm ? termStatus(parentTerm.status) : "idle",
      name: terminalDisplayName(parentTerm, { paneByTerm, tabById }) || parentTerm?.name || parentTerm?.program?.name || "", program: parentTerm?.program?.name ?? "",
      harness: poHarness, turn: parentTerm?.turn ?? null, worktree: poWorktree, cwd: poCwd, needs: 0, orphanedNeeds: [],
    },
  };
  nodes.push(po);
  const attention = run => {
    const board = lookup(sliceBoards, run.runId);
    if ((board?.counts?.needsHuman ?? 0) > 0 || (board?.humanItems?.length ?? 0) > 0 || run.roles.some(r => r.status === "blocked")) return 0;
    if (run.roles.some(r => r.status === "working")) return 1;
    return 2;
  };
  const ordered = [...runs].sort((a, b) => attention(a) - attention(b) || String(a.runId).localeCompare(String(b.runId)));
  for (const run of ordered) {
    const runId = run.runId;
    const gid = `run:${runId}`;
    const runPreset = lookup(presetsByRun, runId) ?? lookup(presetsById, run.presetId);
    const runMeta = lookup(metasByRun, runId);
    const templates = (runPreset?.roles ?? []).filter(r => r && typeof r.id === "string" && r.id.trim());
    const inferred = templates.length === 0;
    const rg = presetRoleGraph(templates);
    const paired = inferred ? { chains: [], chainOf: new Map() } : derivePairedChains(templates);
    const peerBundles = inferred ? { bundles: [], bundleOf: new Map() } : derivePeerBundles(templates);
    groups.push({
      id: gid,
      label: `${String(run.presetId || "team").toUpperCase()} · #${String(runId).toUpperCase()}${inferred ? " · INFERRED" : ""}`,
      data: { runId, presetId: run.presetId ?? null, inferred, cwd: run.cwd ?? null },
    });
    edges.push({ id: `${runId}:stem`, from: FLOW_PO, to: gid, route: "h", rank: false, data: { kind: "stem", emphasis: "quiet" } });
    const board = lookup(sliceBoards, runId);
    const slices = board?.slices ?? [];
    const sliceById = new Map(slices.map(sl => [sl.id, sl]));
    const roleAddrById = new Map((run.roles ?? []).map(r => [r.id, r.address]));
    for (const item of board?.humanItems ?? []) {
      humanItems.push({
        ...item,
        runId,
        presetId: run.presetId ?? null,
        ownerAddress: (item.from && roleAddrById.get(item.from)) || parent || null,
      });
      summary.humanItems++;
      summary.need++;
      po.data.needs++;
    }
    const instances = run.roles.map((entry, index) => {
      const { template, ord } = inferred ? { template: null, ord: 1 } : templateFor(templates, entry.id);
      const tIndex = template ? templates.indexOf(template) : templates.length;
      return { entry, template, ord, tIndex, index, nodeId: `${runId}/${entry.id}` };
    }).sort((a, b) => a.tIndex - b.tIndex || a.ord - b.ord || a.index - b.index);
    const byRole = new Map(instances.map(inst => [inst.entry.id, inst]));
    const ofTemplate = tid => instances.filter(inst => inst.template?.id === tid);
    const liveIds = new Set(run.roles.map(r => r.id));

    // Map both paired chain instances and standalone scalable band-0 roles into unified #k left-tab lanes.
    const laneIdOfInst = new Map();
    const laneColOfInst = new Map();
    const laneEntriesByRoot = new Map();
    const lastLaneByRoot = new Map();
    if (!inferred) {
      for (const ch of paired.chains) {
        const ordSet = new Set();
        for (const tid of ch.memberIds) {
          for (const inst of ofTemplate(tid)) ordSet.add(inst.ord);
        }
        const ords = [...ordSet].sort((a, b) => a - b);
        const entries = [];
        for (const ord of ords) {
          const laneId = `${runId}/${ch.rootId}#${ord}`;
          lanes.push({ id: laneId, label: `#${ord}`, stack: false, data: { label: `#${ord}`, runId, rootId: ch.rootId, ord } });
          lastLaneByRoot.set(ch.rootId, laneId);
          // Match naming style of existing ord=1 instance ("fixer" vs "fixer-1").
          const usesBareOrd1 = ord === 1 && ch.memberIds.some(tid => byRole.has(tid));
          for (const m of ch.members) {
            const tid = m.id;
            const inst = ofTemplate(tid).find(x => x.ord === ord) ?? null;
            if (inst) {
              laneIdOfInst.set(inst.nodeId, laneId);
              laneColOfInst.set(inst.nodeId, m.laneCol);
              entries.push({ kind: "live", inst, laneId, laneCol: m.laneCol });
            } else {
              const expectedId = ord === 1 && usesBareOrd1 ? tid : `${tid}-${ord}`;
              // When another ordinal of this template is already live, bare ID triggers scale-out in CLI; send `<tid>-1` explicitly.
              const launchRoleId = ord === 1 && ofTemplate(tid).length > 0 ? `${tid}-1` : expectedId;
              entries.push({ kind: "vacant", laneId, laneCol: m.laneCol, ord, tid, expectedId, launchRoleId, rootId: ch.rootId, template: rg.byId.get(tid) ?? null });
            }
          }
        }
        laneEntriesByRoot.set(ch.rootId, entries);
      }
      for (const pb of peerBundles.bundles) {
        const ordSet = new Set();
        for (const tid of pb.memberIds) {
          for (const inst of ofTemplate(tid)) ordSet.add(inst.ord);
        }
        const ords = [...ordSet].sort((a, b) => a - b);
        const entries = [];
        for (const ord of ords) {
          const laneId = `${runId}/bundle:${pb.bundleId}#${ord}`;
          lanes.push({ id: laneId, kind: "bundle", label: `#${ord}`, stack: false, data: { label: `#${ord}`, kind: "bundle", runId, bundle: pb.bundleId, rootId: pb.rootId, ord } });
          lastLaneByRoot.set(pb.rootId, laneId);
          const usesBareOrd1 = ord === 1 && pb.memberIds.some(tid => byRole.has(tid));
          for (const tid of pb.memberIds) {
            const inst = ofTemplate(tid).find(x => x.ord === ord) ?? null;
            if (inst) {
              laneIdOfInst.set(inst.nodeId, laneId);
              laneColOfInst.set(inst.nodeId, 0);
              entries.push({ kind: "live", inst, laneId, laneCol: 0 });
            } else {
              const tpl = rg.byId.get(tid) ?? null;
              // Optional bundle members that have never launched in this run stay hidden unless at least one ordinal is live.
              if (tpl?.default === false && ofTemplate(tid).length === 0) continue;
              const expectedId = ord === 1 && usesBareOrd1 ? tid : `${tid}-${ord}`;
              const launchRoleId = ord === 1 && ofTemplate(tid).length > 0 ? `${tid}-1` : expectedId;
              entries.push({ kind: "vacant", laneId, laneCol: 0, ord, tid, expectedId, launchRoleId, rootId: pb.rootId, template: tpl });
            }
          }
        }
        laneEntriesByRoot.set(pb.rootId, entries);
      }
      for (const role of templates) {
        if (!role.scalable || role.verify || paired.chainOf.has(role.id) || peerBundles.bundleOf.has(role.id)) continue;
        const liveInsts = ofTemplate(role.id);
        if (!liveInsts.length) continue;
        const entries = [];
        for (const inst of liveInsts) {
          const laneId = `${runId}/${role.id}#${inst.ord}`;
          lanes.push({ id: laneId, label: `#${inst.ord}`, stack: false, data: { label: `#${inst.ord}`, runId, rootId: role.id, ord: inst.ord } });
          lastLaneByRoot.set(role.id, laneId);
          laneIdOfInst.set(inst.nodeId, laneId);
          laneColOfInst.set(inst.nodeId, 0);
          entries.push({ kind: "live", inst, laneId, laneCol: 0 });
        }
        laneEntriesByRoot.set(role.id, entries);
      }
    }

    const edgeIds = new Set();
    const structural = (kind, a, b, { route = null } = {}) => {
      const eid = `${runId}:${kind}:${a.entry.id}>${b.entry.id}`;
      if (edgeIds.has(eid)) return;
      edgeIds.add(eid);
      const sameLane = Boolean(laneIdOfInst.get(a.nodeId) && laneIdOfInst.get(a.nodeId) === laneIdOfInst.get(b.nodeId));
      const finalRoute = sameLane ? null : route;
      edges.push({
        id: eid, from: a.nodeId, to: b.nodeId,
        rank: kind === "take" && !sameLane,
        ...(finalRoute ? { route: finalRoute } : {}),
        data: { kind },
      });
    };
    if (!inferred) {
      for (const inst of instances) {
        if (!inst.template || inst.template.verify) continue;
        for (const up of rg.upstreamOf(inst.template.id)) {
          for (const a of ofTemplate(up)) {
            if (inst.template.paired && a.ord !== inst.ord) continue;
            structural("take", a, inst);
          }
        }
      }
      for (const inst of instances) {
        if (!inst.template?.verify) continue;
        for (const target of rg.reviewedBy(inst.template)) {
          const targetSpec = rg.byId.get(target);
          const srcs = ofTemplate(target);
          // Scalable targets always route via the right collector rail (even at n=1) so wires never pierce the scale stub below.
          const useRail = !inst.template.paired && (Boolean(targetSpec?.scalable) || srcs.length >= 2);
          for (const a of srcs) {
            if (inst.template.paired && a.ord !== inst.ord) continue;
            structural("rev", a, inst, { route: useRail ? "rail" : null });
          }
        }
      }
    }
    // Live slice traffic: which edge carries which slice right now.
    const traffic = new Map();
    const dynamicEdges = [];
    const carry = (fromId, toId, item, { create = true } = {}) => {
      const from = fromId === FLOW_PO ? FLOW_PO : byRole.get(fromId)?.nodeId;
      const to = byRole.get(toId)?.nodeId;
      if (!from || !to || from === to) return;
      let eid = fromId === FLOW_PO ? null : [`${runId}:take:${fromId}>${toId}`, `${runId}:rev:${fromId}>${toId}`].find(id => edgeIds.has(id));
      if (!eid) {
        if (!create) return;
        eid = fromId === FLOW_PO ? `${runId}:po>${toId}` : `${runId}:ev:${fromId}>${toId}`;
        if (!edgeIds.has(eid)) {
          edgeIds.add(eid);
          dynamicEdges.push({ id: eid, from, to, rank: false, data: { kind: "event" } });
        }
      }
      if (!traffic.has(eid)) traffic.set(eid, []);
      traffic.get(eid).push(item);
    };
    const owned = new Map();
    const reviewing = new Map();
    const reviewedHistory = new Map();
    const stalledRoles = new Set();
    for (const sl of slices) {
      if (!owned.has(sl.owner)) owned.set(sl.owner, []);
      owned.get(sl.owner).push(sl);
      for (const check of sl.checks ?? []) {
        if (!reviewedHistory.has(check.id)) reviewedHistory.set(check.id, []);
        reviewedHistory.get(check.id).push({ slice: sl, check });
      }
      if (sl.phase === "needs-human" && !byRole.has(sl.owner)) {
        po.data.orphanedNeeds.push({ runId, slice: sl });
        po.data.needs++;
        summary.need++;
        continue;
      }
      if (sl.phase === "done" || sl.phase === "needs-human") continue;
      const up = sl.upstream ? sliceById.get(sl.upstream) : null;
      const quiet = typeof sl.updatedAt === "number" && now - sl.updatedAt > STALL_MS;
      const idle = roleId => {
        const st = byRole.get(roleId)?.entry.status;
        return st !== "working" && st !== "blocked";
      };
      if (sl.phase === "active") {
        if (up?.owner) carry(up.owner, sl.owner, { rank: EDGE_RANK.active, emphasis: "live", arrow: "to", text: `${up.id}${up.phase === "done" ? " ✓" : ""} → ${sl.id}` });
        else carry(FLOW_PO, sl.owner, { rank: EDGE_RANK.active, emphasis: "live", arrow: "to", text: sl.id });
      } else if (sl.phase === "queued") {
        if (up?.owner) carry(up.owner, sl.owner, { rank: EDGE_RANK.queued, emphasis: "soft", arrow: "to", text: null }, { create: false });
      } else if (sl.phase === "reviewing") {
        for (const check of sl.checks ?? []) {
          if (check.verdict) continue;
          carry(sl.owner, check.id, { rank: EDGE_RANK.review, emphasis: "live", arrow: "to", text: `${sliceTag(sl)} · 검토 중` });
          if (!reviewing.has(check.id)) reviewing.set(check.id, []);
          reviewing.get(check.id).push(sl);
          if (quiet && idle(check.id)) stalledRoles.add(check.id);
        }
      } else if (sl.phase === "fixing") {
        for (const check of (sl.checks ?? []).filter(c => c.verdict === "fail")) {
          carry(sl.owner, check.id, { rank: EDGE_RANK.fail, emphasis: "fail", arrow: "from", text: `${sl.id} ✗ r${sl.round}` });
        }
        if (quiet && idle(sl.owner)) stalledRoles.add(sl.owner);
      }
    }
    edges.push(...dynamicEdges);
    for (const edge of edges) {
      const items = traffic.get(edge.id);
      if (!items?.length) continue;
      items.sort((a, b) => a.rank - b.rank);
      const top = items[0];
      const more = items.slice(1).filter(item => item.text).length;
      edge.data = { ...edge.data, emphasis: top.emphasis, arrow: top.arrow, priority: top.rank,
        label: top.text ? `${top.text}${more ? ` +${more}` : ""}` : null };
    }

    const isStructuredTemplate = tid => Boolean(
      rg.upstreamOf(tid).length > 0 || rg.downstreamOf(tid).length > 0
      || rg.reviewersOf(tid).length > 0 || paired.chainOf.has(tid) || peerBundles.bundleOf.has(tid) || rg.byId.get(tid)?.verify,
    );
    const hasStructuredRoles = !inferred && instances.some(inst => inst.template && isStructuredTemplate(inst.template.id));
    const emitInstanceNode = (inst, laneId = null, laneCol = 0) => {
      const { entry, template } = inst;
      const liveTerm = lookup(liveByAddr, entry.address) ?? null;
      const mine = owned.get(entry.id) ?? [];
      const open = mine.filter(sl => sl.phase !== "done")
        .sort((a, b) => (PHASE_PRIORITY[a.phase] ?? 9) - (PHASE_PRIORITY[b.phase] ?? 9));
      const current = open[0] ?? null;
      const needs = open.some(sl => sl.phase === "needs-human") || entry.status === "blocked";
      const fixing = open.some(sl => sl.phase === "fixing");
      const status = needs ? "blocked" : termStatus(entry.status);
      const reviewingList = reviewing.get(entry.id) ?? [];
      const reviewingNow = reviewingList[0] ?? null;
      const revHist = reviewedHistory.get(entry.id) ?? [];
      const stalled = stalledRoles.has(entry.id);
      const awaitingPo = open.some(sl => sl.phase === "awaiting-po");
      const phase = needs ? "확인 필요" : stalled ? "정체?" : fixing ? "수정 중" : awaitingPo ? "검토자 대기" : status === "working" ? (reviewingNow ? "검토 중" : "작업 중") : null;
      const instCommand = runMeta?.instanceCommands?.[entry.id] ?? null;
      const harness = mergeProbedHarness(
        instCommand ? describeRoleCommand(instCommand, null) : template ? describeRoleCommand(template.command, template.routeError) : describeTerminalHarness(liveTerm ?? entry),
        lookup(probedModels, entry.address),
      );
      const isVerifierView = Boolean(template?.verify) || (mine.length === 0 && revHist.length > 0);
      let metric = needs && current?.phase === "needs-human" ? "⏸ 확인 필요"
        : fixing && current?.failNote ? `✗ ${current.failNote.by}`
          : current ? sliceTag(current)
            : reviewingNow ? `${sliceTag(reviewingNow)}${reviewingList.length > 1 ? ` +${reviewingList.length - 1}` : ""}` : null;
      if (!metric && isVerifierView && revHist.length > 0) {
        const passed = revHist.filter(x => x.check.verdict === "pass").length;
        metric = `✓ ${passed}/${revHist.length}`;
      }
      const segments = isVerifierView && revHist.length > 0
        ? revHist.slice(-12).map(({ check }) => (check.verdict === "pass" ? "done" : check.verdict === "fail" ? "fail" : "live"))
        : mine.slice(-12).map(sl => segmentOf(sl.phase));
      const activity = roleActivity(entry);
      const roleCwd = liveTerm?.foreground?.cwd || liveTerm?.cwd || null;
      const rolePane = lookup(paneByTerm, entry.address);
      const roleWorktree = inferWorktreeLabel(roleCwd, run.cwd ?? poCwd, worktreesByCwd, rolePane);
      const dedicated = Boolean(template?.verify && template?.paired);
      const sharedN1 = Boolean(template?.verify && !template?.paired && rg.reviewedBy(template).some(t => rg.byId.get(t)?.scalable));
      const isBand1Verify = Boolean(template?.verify && !laneId);
      const isLooseRole = Boolean(hasStructuredRoles && template && !isStructuredTemplate(template.id));
      const band = isBand1Verify ? 1 : isLooseRole ? 2 : 0;
      const alignTargets = isBand1Verify
        ? rg.reviewedBy(template).flatMap(t => ofTemplate(t).map(x => x.nodeId))
        : [];
      nodes.push({
        id: inst.nodeId, group: gid, w: 228, h: 94,
        band,
        ...(laneId ? { lane: laneId, laneCol } : {}),
        ...(isBand1Verify ? { alignTo: alignTargets } : {}),
        data: {
          kind: "role", runId, roleId: entry.id, address: entry.address, entry, template, harness, status, phase, needs, fixing,
          activity, metric, stalled, slice: current ?? reviewingNow, slices: mine, turn: liveTerm?.turn ?? null,
          worktree: roleWorktree, cwd: roleCwd, pairedAnchor: pairAnchorOf(template), dedicated, sharedN1,
          segments,
        },
      });
      summary.roles++;
      if (needs) summary.need++;
      else if (fixing) summary.fixing++;
      else if (status === "working") summary.working++;
      else if (status === "done") summary.done++;
      else summary.idle++;
      if (needs) {
        po.data.needs++;
        const reason = current?.phase === "needs-human"
          ? (current.blockedReason === "round-cap" ? "라운드 상한 도달" : current.blockedReason || "검토자 없음 — 사람 확인")
          : activity ?? "blocked";
        dock.push({ id: inst.nodeId, status: "blocked", title: entry.id, tag: `#${runId}`, text: reason, rank: 0 });
      } else if (stalled) {
        dock.push({ id: inst.nodeId, status: "blocked", title: entry.id, tag: `#${runId}`, text: "정체? (2분+ 무응답)", rank: 0.5 });
      } else if (fixing) {
        dock.push({ id: inst.nodeId, status: termStatus(entry.status) === "working" ? "working" : "error", title: entry.id, tag: `#${runId}`,
          text: current?.failNote ? `✗ ${current.failNote.by}${current.failNote.summary ? ` "${current.failNote.summary}"` : ""}` : "수정 중", rank: 1 });
      } else if (status === "working") {
        dock.push({ id: inst.nodeId, status, title: entry.id, tag: `#${runId}`, text: activity ?? phase ?? "", rank: 2 });
      }
    };

    // Emit lane-grouped scalable/paired instances (including vacant slots) in template order, then standalone instances.
    const emittedInsts = new Set();
    const emittedRoots = new Set();
    for (const inst of instances) {
      if (emittedInsts.has(inst.nodeId)) continue;
      const laneId = laneIdOfInst.get(inst.nodeId);
      if (laneId && inst.template) {
        const rootId = paired.chainOf.get(inst.template.id)?.rootId ?? peerBundles.bundleOf.get(inst.template.id)?.rootId ?? inst.template.id;
        if (!emittedRoots.has(rootId)) {
          emittedRoots.add(rootId);
          for (const item of laneEntriesByRoot.get(rootId) ?? []) {
            if (item.kind === "live") {
              emittedInsts.add(item.inst.nodeId);
              emitInstanceNode(item.inst, item.laneId, item.laneCol ?? 0);
            } else {
              nodes.push({
                id: `${runId}/vacant:${item.expectedId}`, group: gid, w: 228, h: 94, band: 0,
                lane: item.laneId, laneCol: item.laneCol ?? 0,
                data: {
                  kind: "vacant", runId, presetId: run.presetId ?? null, cwd: run.cwd ?? null,
                  roleId: item.expectedId, launchRoleId: item.launchRoleId, template: item.template,
                  ord: item.ord, laneRoot: item.rootId,
                },
              });
            }
          }
        }
        continue;
      }
      emittedInsts.add(inst.nodeId);
      emitInstanceNode(inst, null, 0);
    }

    // Live scale-out stub directly under the last lane, bundle, or scalable instance when below limits.
    if (!inferred && run.roles.length < MAX_TOTAL_ROLES) {
      const seenStubBundles = new Set();
      for (const role of templates) {
        if (!role.scalable || pairAnchorOf(role)) continue;
        const pb = peerBundles.bundleOf.get(role.id) ?? null;
        if (pb) {
          if (seenStubBundles.has(pb.bundleId)) continue;
          seenStubBundles.add(pb.bundleId);
          const allOrds = pb.memberIds.flatMap(tid => roleLiveInstances(rg.byId.get(tid), liveIds).map(x => x.ord));
          const uniqueOrds = [...new Set(allOrds)].sort((a, b) => a - b);
          if (!uniqueOrds.length || uniqueOrds.length >= MAX_ROLE_INSTANCES) continue;
          const nextOrd = uniqueOrds.at(-1) + 1;
          const spawnMembers = pb.memberIds.filter(tid => rg.byId.get(tid)?.default !== false || ofTemplate(tid).length > 0);
          if (run.roles.length + spawnMembers.length > MAX_TOTAL_ROLES) continue;
          const attachBelow = lastLaneByRoot.get(pb.rootId);
          if (!attachBelow) continue;
          const nextIds = spawnMembers.map(tid => `${tid}-${nextOrd}`);
          nodes.push({
            id: `${runId}/slot:bundle:${pb.bundleId}`, group: gid, h: 22, band: 0, attachBelow,
            data: {
              kind: "slot", runId, presetId: run.presetId ?? null, cwd: run.cwd ?? null,
              role: rg.byId.get(pb.rootId) ?? role, nextOrd, nextIds, isPair: true,
              count: uniqueOrds.length, max: MAX_ROLE_INSTANCES,
              label: `＋ #${nextOrd}  ${nextIds.join(" · ")}`,
              metric: `${uniqueOrds.length}/${MAX_ROLE_INSTANCES}`,
            },
          });
          continue;
        }
        const live = roleLiveInstances(role, liveIds);
        if (!live.length || live.length >= MAX_ROLE_INSTANCES) continue;
        const nextId = nextScaledRoleId(role, liveIds);
        if (!nextId) continue;
        const nextOrd = Number(nextId.slice(role.id.length + 1));
        const chain = paired.chains.find(ch => ch.rootId === role.id) ?? null;
        if (chain) {
          const spawnMembers = chain.memberIds.filter(tid => tid === role.id || rg.byId.get(tid)?.default !== false || ofTemplate(tid).length > 0);
          if (run.roles.length + spawnMembers.length > MAX_TOTAL_ROLES) continue;
          const attachBelow = lastLaneByRoot.get(role.id);
          if (!attachBelow) continue;
          const nextIds = spawnMembers.map(tid => `${tid}-${nextOrd}`);
          nodes.push({
            id: `${runId}/slot:${role.id}`, group: gid, h: 22, band: 0, attachBelow,
            data: {
              kind: "slot", runId, presetId: run.presetId ?? null, cwd: run.cwd ?? null,
              role, nextOrd, nextIds, isPair: nextIds.length > 1,
              count: live.length, max: MAX_ROLE_INSTANCES,
              label: `＋ #${nextOrd}  ${nextIds.join(" · ")}`,
              metric: `${live.length}/${MAX_ROLE_INSTANCES}`,
            },
          });
        } else {
          if (run.roles.length + 1 > MAX_TOTAL_ROLES) continue;
          const attachBelow = lastLaneByRoot.get(role.id) ?? ofTemplate(role.id).at(-1)?.nodeId;
          if (!attachBelow) continue;
          nodes.push({
            id: `${runId}/slot:${role.id}`, group: gid, h: 22, band: 0, attachBelow,
            data: {
              kind: "slot", runId, presetId: run.presetId ?? null, cwd: run.cwd ?? null,
              role, nextOrd, nextIds: [nextId], isPair: false,
              count: live.length, max: MAX_ROLE_INSTANCES,
              label: `＋ #${nextOrd}  ${nextId}`,
              metric: `${live.length}/${MAX_ROLE_INSTANCES}`,
            },
          });
        }
      }
    }
    const servers = run.servers ?? [];
    const seenRunSrvUrls = new Set();
    for (const srv of servers) {
      const srvTerm = lookup(liveByAddr, srv.address) ?? null;
      const rawStatus = termStatus(srv.status);
      const srvStatus = rawStatus === "working" || rawStatus === "blocked" ? rawStatus : "listening";
      const srvDetected = lookup(serversByTerminal, srv.address)?.[0] ?? null;
      const srvUrl = srvDetected?.url ?? extractTerminalUrl(srvTerm ?? srv) ?? (servers.length === 1 ? (board?.previewUrl ?? null) : null);
      if (srvUrl) seenRunSrvUrls.add(srvUrl);
      const srvHarness = describeTerminalHarness(srvTerm ?? srv);
      nodes.push({
        id: `${runId}/server:${srv.id}`, group: gid, w: 212, h: 76, band: 3,
        data: {
          kind: "server", runId, serverId: srv.id, address: srv.address, entry: srv,
          harness: srvHarness, status: srvStatus, url: srvUrl, port: srvDetected?.port ?? null,
        },
      });
    }
    // Listening servers spawned inside a live role terminal (e.g. background dev server inside agent PTY).
    for (const inst of instances) {
      const roleSrvs = lookup(serversByTerminal, inst.entry.address) ?? [];
      roleSrvs.forEach((srv, idx) => {
        if (!srv?.url || seenRunSrvUrls.has(srv.url)) return;
        seenRunSrvUrls.add(srv.url);
        nodes.push({
          id: `${runId}/server:${inst.entry.id}-${idx}`, group: gid, w: 212, h: 76, band: 3,
          alignTo: [inst.nodeId],
          data: {
            kind: "server", runId, serverId: srv.process || `${inst.entry.id} server`, ownerId: inst.entry.id,
            address: inst.entry.address, entry: inst.entry, harness: null, status: "listening",
            url: srv.url, port: srv.port ?? null, cwd: srv.cwd ?? null,
          },
        });
      });
    }
  }
  // Collect listening servers owned by the PO terminal itself or by direct sub-agents.
  const directServers = [];
  const seenDirectSrvUrls = new Set();
  const pushDirectServer = (ownerAddr, ownerName, srv) => {
    if (!srv?.url || seenDirectSrvUrls.has(srv.url)) return;
    seenDirectSrvUrls.add(srv.url);
    directServers.push({ ownerAddr, ownerName, srv });
  };
  if (parent) {
    for (const srv of lookup(serversByTerminal, parent) ?? []) pushDirectServer(parent, "PO", srv);
  }
  const subUrlByAddr = new Map();
  for (const term of subAgents) {
    const list = lookup(serversByTerminal, term.address) ?? [];
    if (list.length === 1 && !isAgentTerm(term) && list[0]?.url) {
      subUrlByAddr.set(term.address, list[0].url);
      seenDirectSrvUrls.add(list[0].url);
    } else {
      for (const srv of list) pushDirectServer(term.address, term.name || term.address, srv);
    }
  }
  if (subAgents.length || directServers.length) {
    const gid = "sub:direct";
    const hasAgent = subAgents.some(isAgentTerm);
    const hasProc = subAgents.some(t => !isAgentTerm(t)) || directServers.length > 0;
    const groupLabel = hasAgent && hasProc ? "SUB-AGENTS & SERVERS · DIRECT"
      : hasProc ? "SERVERS & PROCESSES · DIRECT" : "SUB-AGENTS · DIRECT";
    groups.push({ id: gid, label: groupLabel, data: { kind: "sub", serverCount: directServers.length } });
    edges.push({ id: "sub:stem", from: FLOW_PO, to: gid, route: "h", rank: false, data: { kind: "stem", emphasis: "quiet" } });
    for (const term of subAgents) {
      const isAgent = isAgentTerm(term);
      const rawStatus = termStatus(term.status);
      const status = !isAgent && rawStatus === "idle" ? "listening" : rawStatus;
      const url = subUrlByAddr.get(term.address) ?? extractTerminalUrl(term);
      const harness = mergeProbedHarness(describeTerminalHarness(term), lookup(probedModels, term.address));
      const subPane = lookup(paneByTerm, term.address);
      const rawTitle = liveTitle(term, subPane) || (typeof term.title === "string" && term.title.trim() ? term.title.trim() : null);
      const title = (!isAgent && url) ? url.replace(/^https?:\/\//, "") : rawTitle;
      const name = terminalDisplayName(term, { paneByTerm, tabById }) || term.name || term.program?.name || harness?.name || term.address;
      const subCwd = term.foreground?.cwd || term.cwd || null;
      const subWorktree = inferWorktreeLabel(subCwd, poCwd, worktreesByCwd, subPane);
      nodes.push({
        id: `sub/${term.address}`, group: gid, w: 228, h: 85, band: isAgent ? 0 : 1,
        data: {
          kind: "sub", isAgent, address: term.address, name, program: term.program?.name ?? "", programKey: term.program?.key ?? "",
          harness, url, status, title, cwd: subCwd, worktree: subWorktree, turn: term.turn ?? null,
        },
      });
      summary.roles++;
      if (rawStatus === "working") summary.working++;
      else if (rawStatus === "blocked") { summary.need++; po.data.needs++; }
      else if (rawStatus === "done") summary.done++;
      else summary.idle++;
      if (rawStatus === "blocked" || rawStatus === "working") {
        dock.push({ id: `sub/${term.address}`, status: rawStatus, title: name, tag: isAgent ? "direct" : "proc", text: title ?? "", rank: rawStatus === "blocked" ? 0 : 2 });
      }
    }
    directServers.forEach(({ ownerAddr, ownerName, srv }, idx) => {
      nodes.push({
        id: `sub/srv:${ownerAddr}:${srv.port ?? idx}`, group: gid, w: 212, h: 76, band: subAgents.some(isAgentTerm) ? 1 : 0,
        data: {
          kind: "server", runId: null, serverId: srv.process || (srv.port ? `:${srv.port}` : "server"),
          ownerId: ownerName, address: ownerAddr, entry: null, harness: null, status: "listening",
          url: srv.url, port: srv.port ?? null, cwd: srv.cwd ?? null,
        },
      });
    });
    summary.subAgents = subAgents.length + directServers.length;
  }
  const liveRunIdSet = new Set(ordered.map(r => r.runId));
  for (const item of endedHumanItems ?? []) {
    if (!item || item.resolved || liveRunIdSet.has(item.runId)) continue;
    humanItems.push({
      ...item,
      ended: true,
      ownerAddress: parent || null,
    });
    summary.humanItems++;
    summary.need++;
    po.data.needs++;
  }
  dock.sort((a, b) => a.rank - b.rank);
  return { nodes, edges, groups, lanes, dock: dock.map(({ rank: _rank, ...row }) => row), humanItems, summary, errors: [] };
}

export const HUMAN_CATEGORY_META = {
  auth: { label: "로그인", glyph: "🔐" },
  secret: { label: "시크릿", glyph: "🔑" },
  permission: { label: "권한", glyph: "🛡" },
  decision: { label: "결정", glyph: "⚖" },
  verify: { label: "검증", glyph: "👁" },
  other: { label: "확인", glyph: "📌" },
};

const HUMAN_CATEGORIES = new Set(Object.keys(HUMAN_CATEGORY_META));
const PO_GUIDANCE_KINDS = new Set(["handoff", "review", "result", "ask"]);

const normalizeHumanOptions = raw => {
  if (!Array.isArray(raw)) return [];
  const out = [];
  raw.forEach((entry, idx) => {
    if (!entry || typeof entry !== "object") return;
    const label = typeof entry.label === "string" ? entry.label.trim() : "";
    if (!label) return;
    const id = typeof entry.id === "string" && entry.id.trim() ? entry.id.trim() : String.fromCharCode(65 + (idx % 26));
    const detail = typeof entry.detail === "string" && entry.detail.trim() ? entry.detail.trim() : null;
    out.push({ id, label, ...(detail ? { detail } : {}) });
  });
  return out;
};

export function deriveHumanItems(events = []) {
  const map = new Map();
  for (const event of events) {
    if (!event || typeof event !== "object") continue;
    if (event.kind === "human-need" && typeof event.humanId === "string" && /^H[1-9]\d*$/.test(event.humanId)) {
      const sliceVal = typeof event.slice === "string" && /^S[1-9]\d*$/.test(event.slice) ? event.slice : null;
      const opts = normalizeHumanOptions(event.options);
      const existing = map.get(event.humanId);
      if (existing && !existing.resolved) {
        if (sliceVal && !existing.slices.includes(sliceVal)) existing.slices.push(sliceVal);
        if (!existing.slice && sliceVal) existing.slice = sliceVal;
        if (event.summary) existing.summary = event.summary;
        if (HUMAN_CATEGORIES.has(event.category) && (event.category !== "other" || existing.category === "other")) {
          existing.category = event.category;
        }
        if (event.context) existing.context = event.context;
        if (opts.length) existing.options = opts;
        if (event.recommend) existing.recommend = event.recommend;
        if (event.resume) existing.resume = event.resume;
        if (event.resumeFile) existing.resumeFile = event.resumeFile;
        if (event.action) existing.action = event.action;
        if (event.impact) existing.impact = event.impact;
        if (event.url) existing.url = event.url;
        if (event.artifact) existing.artifact = event.artifact;
        if (Number.isInteger(event.importance)) existing.importance = event.importance;
        if (event.dedupeKey) existing.dedupeKey = event.dedupeKey;
        existing.updatedAt = event.ts ?? existing.updatedAt;
      } else {
        map.set(event.humanId, {
          id: event.humanId,
          category: HUMAN_CATEGORIES.has(event.category) ? event.category : "other",
          importance: Number.isInteger(event.importance) ? event.importance : null,
          summary: event.summary ?? "",
          context: event.context ?? null,
          options: opts,
          recommend: event.recommend ?? null,
          resume: event.resume ?? null,
          resumeFile: event.resumeFile ?? null,
          action: event.action ?? null,
          impact: event.impact ?? null,
          from: event.from ?? null,
          slice: sliceVal,
          slices: sliceVal ? [sliceVal] : [],
          dedupeKey: typeof event.dedupeKey === "string" && event.dedupeKey.trim() ? event.dedupeKey.trim() : null,
          url: event.url ?? null,
          artifact: event.artifact ?? null,
          createdAt: event.ts ?? null,
          updatedAt: event.ts ?? null,
          resolved: false,
          dismissed: false,
          resolvedAt: null,
          resolvedBy: null,
          choice: null,
          resolution: null,
        });
      }
      continue;
    }
    if (event.kind === "human-resolve" && typeof event.humanId === "string") {
      const item = map.get(event.humanId);
      if (item && !item.resolved) {
        item.resolved = true;
        item.dismissed = Boolean(event.dismissed);
        item.resolvedAt = event.ts ?? null;
        item.resolvedBy = event.from ?? "human";
        item.choice = typeof event.choice === "string" && event.choice.trim() ? event.choice.trim() : null;
        item.resolution = event.summary ?? null;
        item.updatedAt = event.ts ?? item.updatedAt;
      }
    }
  }
  return [...map.values()];
}

const PHASE_PRIORITY = {
  "needs-human": 0,
  fixing: 1,
  "awaiting-po": 2,
  reviewing: 3,
  active: 4,
  queued: 5,
  done: 6,
};

export function deriveSliceBoard(jsonlText, maxVisibleOrOpts = 3, extraOpts = {}) {
  const opts = maxVisibleOrOpts && typeof maxVisibleOrOpts === "object"
    ? maxVisibleOrOpts
    : { maxVisible: maxVisibleOrOpts, ...extraOpts };
  const maxVisible = Number.isFinite(opts.maxVisible) ? opts.maxVisible : 3;
  const hasParent = opts.hasParent ?? null;
  const map = new Map();
  const touched = new Map();
  const recentEvents = [];
  const parsedEvents = [];
  let latestPreviewUrl = null;
  for (const line of String(jsonlText ?? "").split("\n")) {
    if (!line.trim()) continue;
    let event;
    try { event = JSON.parse(line); } catch { continue; }
    parsedEvents.push(event);
    if (event && typeof event === "object" && event.kind) {
      const ev = {
        ts: event.ts ?? null, from: event.from ?? "", to: event.to ?? "", kind: event.kind,
        slice: event.slice ?? null, round: event.round ?? null, verdict: event.verdict ?? null,
        settled: Boolean(event.settled), summary: event.summary ?? "",
      };
      const prev = recentEvents.at(-1);
      if (prev && ev.ts && prev.ts === ev.ts && prev.from === ev.from && prev.kind === ev.kind
        && prev.slice === ev.slice && prev.round === ev.round && prev.verdict === ev.verdict && ev.to) {
        const targets = prev.to ? prev.to.split(",") : [];
        if (!targets.includes(ev.to)) prev.to = [...targets, ev.to].join(",");
      } else {
        recentEvents.push(ev);
      }
    }
    if (event?.kind !== "human-need" && typeof event?.url === "string" && event.url) latestPreviewUrl = event.url;
    if (event?.kind === "human-need" || event?.kind === "human-resolve" || event?.kind === "decision") continue;
    if (typeof event?.slice !== "string" || !/^S[1-9]\d*$/.test(event.slice)) continue;
    const id = event.slice;
    const at = Date.parse(event.ts);
    if (Number.isFinite(at) && at > (touched.get(id) ?? -Infinity)) touched.set(id, at);
    let slice = map.get(id);
    if (event.kind === "close" && slice) {
      if (!slice.closed) {
        slice.closed = true;
        slice.outcome = "closed";
        slice.closeReason = event.summary ?? null;
        slice.blocked = false;
        slice.blockedReason = null;
        slice.needsOperator = false;
        slice.missingReviewers = [];
        slice.state = "settled";
      }
      continue;
    }
    if (slice?.closed) continue;
    if (event.kind === "handoff" && event.from === "parent") {
      if (!slice) {
        slice = {
          id,
          owner: event.to ?? "",
          summary: event.summary ?? "",
          accept: event.accept ?? "",
          upstream: event.upstream ?? null,
          input: event.input ?? null,
          auto: Boolean(event.auto),
          state: event.queued ? "queued" : "active",
          phase: event.queued ? "queued" : "active",
          round: 0,
          roundsSincePo: 0,
          closed: false,
          outcome: null,
          closeReason: null,
          blocked: false,
          blockedReason: null,
          needsOperator: false,
          missingReviewers: [],
          url: null,
          diff: null,
          stat: null,
          artifact: event.artifact ?? null,
          nextAccept: null,
          large: false,
          verifiers: [],
          verdicts: {},
          settledRound: 0,
          handedOff: false,
        };
        map.set(id, slice);
      } else if (event.dequeued) {
        slice.state = "active";
      } else {
        if (!event.auto) {
          slice.roundsSincePo = 0;
          slice.blocked = false;
          slice.blockedReason = null;
          slice.needsOperator = false;
        }
        if (event.accept) slice.accept = event.accept;
      }
      continue;
    }
    if (event.from === "parent" && !event.auto && PO_GUIDANCE_KINDS.has(event.kind) && slice) {
      slice.roundsSincePo = 0;
      slice.blocked = false;
      slice.blockedReason = null;
      slice.needsOperator = false;
      continue;
    }
    if (event.kind === "blocked" && slice) {
      slice.blocked = true;
      slice.blockedReason = event.reason ?? event.summary ?? "blocked";
      continue;
    }
    if (event.kind === "ready") {
      if (!slice) {
        slice = {
          id,
          owner: event.from ?? "",
          summary: event.summary ?? "",
          accept: event.accept ?? "",
          upstream: null,
          input: null,
          auto: false,
          state: "ready",
          phase: "reviewing",
          round: 0,
          roundsSincePo: 0,
          closed: false,
          outcome: null,
          closeReason: null,
          blocked: false,
          blockedReason: null,
          needsOperator: false,
          missingReviewers: [],
          url: null,
          diff: null,
          stat: null,
          artifact: null,
          nextAccept: null,
          large: false,
          verifiers: [],
          verdicts: {},
          settledRound: 0,
          handedOff: false,
        };
        map.set(id, slice);
      }
      const r = Number.isInteger(event.round) && event.round > 0 ? event.round : Math.max(1, slice.round);
      if (r > slice.round) {
        slice.round = r;
        slice.roundsSincePo++;
        slice.verifiers = [];
        slice.verdicts = {};
        slice.state = "ready";
        slice.blocked = false;
        slice.blockedReason = null;
        slice.needsOperator = false;
        slice.missingReviewers = [];
      }
      if (event.url !== undefined) slice.url = event.url;
      if (event.diff) slice.diff = event.diff;
      if (event.stat) slice.stat = event.stat;
      if (event.artifact) slice.artifact = event.artifact;
      if (event.nextAccept) slice.nextAccept = event.nextAccept;
      if (event.needsOperator) slice.needsOperator = true;
      if (Array.isArray(event.missingReviewers) && event.missingReviewers.length) {
        slice.missingReviewers = [...event.missingReviewers];
      }
      if (event.handedOff) {
        slice.handedOff = true;
        slice.closed = true;
        slice.outcome = slice.outcome ?? "delivered";
        slice.needsOperator = false;
        slice.missingReviewers = [];
        slice.state = "settled";
        slice.settledRound = Math.max(slice.settledRound, r);
      }
      slice.large = Boolean(event.large);
      if (event.to && event.to !== "parent" && !slice.verifiers.includes(event.to)) {
        slice.verifiers.push(event.to);
      }
      continue;
    }
    if ((event.verdict === "pass" || event.verdict === "fail") && slice && !slice.closed) {
      const r = Number.isInteger(event.round) && event.round > 0 ? event.round : slice.round;
      if (r === slice.round) {
        slice.verdicts[event.from] = { verdict: event.verdict, summary: event.summary ?? "" };
      }
      continue;
    }
    if (event.settled === true && slice && !slice.closed) {
      const r = Number.isInteger(event.round) && event.round > 0 ? event.round : slice.round;
      slice.settledRound = Math.max(slice.settledRound, r);
      if (slice.settledRound >= slice.round && slice.round > 0) {
        slice.state = "settled";
        const vals = Object.values(event.verdicts ?? {});
        if (vals.length > 0 && vals.every(v => v === "pass")) {
          slice.closed = true;
          slice.outcome = "passed";
        }
      }
    }
  }
  const all = [...map.values()];
  for (const s of all) {
    const verdictList = Object.values(s.verdicts);
    const anyFail = verdictList.some(v => v.verdict === "fail");
    if (s.closed || s.handedOff) s.phase = "done";
    else if (s.blocked) s.phase = "needs-human";
    else if (s.state === "settled") s.phase = anyFail ? "fixing" : "done";
    else if (s.state === "ready") {
      if (anyFail) s.phase = "fixing";
      else if (s.verifiers.length > 0) s.phase = "reviewing";
      else if (s.missingReviewers.length > 0) s.phase = "awaiting-po";
      else if (s.needsOperator || hasParent === false) s.phase = "needs-human";
      else s.phase = "done";
    } else if (s.state === "active") s.phase = "active";
    else s.phase = "queued";
  }
  const allHumanItems = deriveHumanItems(parsedEvents);
  const humanItems = allHumanItems.filter(item => !item.resolved);
  const resolvedHumanCount = allHumanItems.length - humanItems.length;
  const linkedDecisionHumans = new Set();
  let explicitDecisionCount = 0;
  for (const event of parsedEvents) {
    if (event?.kind === "decision" && typeof event.decisionId === "string" && /^D[1-9]\d*$/.test(event.decisionId)) {
      const imp = Number.isInteger(event.importance) ? event.importance : 3;
      if (imp < 3) continue;
      explicitDecisionCount++;
      if (typeof event.humanId === "string" && /^H[1-9]\d*$/.test(event.humanId)) linkedDecisionHumans.add(event.humanId);
    }
  }
  const humanDecisionCount = allHumanItems.filter(item => {
    if (linkedDecisionHumans.has(item.id) && item.dismissed) return false;
    if (item.category !== "decision") return false;
    if (Number.isInteger(item.importance) && item.importance < 3) return false;
    return true;
  }).length;
  const decisionCount = explicitDecisionCount + humanDecisionCount;
  const lineageCache = new Map();
  const lineageLabel = slice => {
    if (lineageCache.has(slice.id)) return lineageCache.get(slice.id);
    const parts = [];
    const seen = new Set();
    let cur = slice;
    while (cur && !seen.has(cur.id)) {
      seen.add(cur.id);
      parts.unshift(cur === slice ? cur.id : `${cur.id}${cur.phase === "done" && cur.outcome !== "closed" ? " ✓" : ""}`);
      cur = cur.upstream ? map.get(cur.upstream) : null;
    }
    const label = parts.join(" › ");
    lineageCache.set(slice.id, label);
    return label;
  };
  const slices = all.map(s => {
    const checks = s.verifiers.map(v => ({ id: v, verdict: s.verdicts[v]?.verdict ?? null, summary: s.verdicts[v]?.summary ?? "" }));
    const failCheck = s.closed ? null : (checks.find(c => c.verdict === "fail") ?? null);
    return {
      id: s.id,
      owner: s.owner,
      summary: s.summary,
      accept: s.accept || "",
      nextAccept: s.nextAccept ?? null,
      updatedAt: touched.get(s.id) ?? null,
      upstream: s.upstream,
      lineage: lineageLabel(s),
      state: s.state,
      phase: s.phase,
      outcome: s.outcome ?? null,
      closeReason: s.closeReason ?? null,
      missingReviewers: s.missingReviewers ?? [],
      round: s.round,
      url: s.url,
      diff: s.diff,
      stat: s.stat ?? null,
      artifact: s.artifact ?? s.input ?? null,
      blockedReason: s.blockedReason,
      large: s.large,
      verdicts: Object.fromEntries(Object.entries(s.verdicts).map(([k, v]) => [k, v.verdict])),
      checks,
      failNote: failCheck ? { by: failCheck.id, summary: failCheck.summary } : null,
    };
  });
  const openRaw = slices.filter(s => s.phase !== "done");
  const openSorted = [...openRaw].sort((a, b) => (PHASE_PRIORITY[a.phase] ?? 9) - (PHASE_PRIORITY[b.phase] ?? 9));
  const needsHuman = openSorted.filter(s => s.phase === "needs-human");
  const allInProgress = openSorted.filter(s => s.phase !== "needs-human");
  const inProgress = allInProgress.slice(0, maxVisible);
  const hiddenInProgressCount = Math.max(0, allInProgress.length - inProgress.length);
  const closedCount = slices.filter(s => s.phase === "done" && s.outcome === "closed").length;
  const settledCount = slices.filter(s => s.phase === "done" && s.outcome !== "closed").length;
  const visible = openRaw.slice(0, maxVisible).map(s => ({
    id: s.id,
    owner: s.owner,
    state: s.state,
    round: s.round,
    url: s.url,
    large: s.large,
    checks: s.checks.map(c => ({ id: c.id, verdict: c.verdict })),
  }));
  const hiddenOpenCount = Math.max(0, openRaw.length - visible.length);
  const counts = {
    needsHuman: needsHuman.length,
    humanItems: humanItems.length,
    fixing: allInProgress.filter(s => s.phase === "fixing").length,
    active: allInProgress.filter(s => s.phase === "reviewing" || s.phase === "active" || s.phase === "queued" || s.phase === "awaiting-po").length,
    done: settledCount,
    ...(closedCount > 0 ? { closed: closedCount } : {}),
  };
  return {
    previewUrl: latestPreviewUrl,
    visible,
    hiddenOpenCount,
    settledCount,
    closedCount,
    slices,
    needsHuman,
    humanItems,
    resolvedHumanCount,
    allHumanItems,
    decisionCount,
    inProgress,
    hiddenInProgressCount,
    counts,
    recentEvents: recentEvents.slice(-24),
  };
}

export function groupRunsByParent(runs, liveByAddr = null, sliceBoards = null, allTerminals = [], serversByTerminal = null, endedHumanItems = []) {
  const groups = new Map();
  const ensure = parent => {
    const key = parent ?? "__none__";
    if (!groups.has(key)) {
      groups.set(key, {
        key,
        parent,
        runs: [],
        subs: [],
        servers: [],
        endedHumanItems: [],
        subCount: 0,
        serverCount: 0,
        roleCount: 0,
        workingCount: 0,
        blockedCount: 0,
        needsHumanCount: 0,
        humanItemsCount: 0,
        fixingCount: 0,
        activeSliceCount: 0,
      });
    }
    return groups.get(key);
  };
  const liveMap = new Map((allTerminals ?? []).filter(t => t?.state === "live").map(t => [t.address, t]));
  const roleToParent = new Map();
  const liveRunIds = new Set();
  for (const run of runs ?? []) {
    liveRunIds.add(run.runId);
    const parent = run.parent ?? null;
    const bucket = ensure(parent);
    bucket.runs.push(run);
    for (const role of run.roles ?? []) {
      bucket.roleCount++;
      if (role.address) roleToParent.set(role.address, parent);
      if (role.status === "working") bucket.workingCount++;
      else if (role.status === "blocked") {
        bucket.blockedCount++;
        bucket.needsHumanCount++;
      }
    }
    const board = sliceBoards instanceof Map ? sliceBoards.get(run.runId) : sliceBoards?.[run.runId];
    if (board?.counts) {
      const hCount = board.humanItems?.length ?? board.counts.humanItems ?? 0;
      bucket.humanItemsCount += hCount;
      bucket.needsHumanCount += (board.counts.needsHuman ?? 0) + hCount;
      bucket.fixingCount += board.counts.fixing ?? 0;
      bucket.activeSliceCount += board.counts.active ?? 0;
    }
  }
  for (const item of endedHumanItems ?? []) {
    if (!item || item.resolved || liveRunIds.has(item.runId)) continue;
    const bucket = ensure(item.parent ?? null);
    bucket.endedHumanItems.push(item);
    bucket.humanItemsCount++;
    bucket.needsHumanCount++;
  }
  const rootOf = addr => {
    let cur = addr;
    const seen = new Set();
    while (cur && !seen.has(cur)) {
      seen.add(cur);
      if (roleToParent.has(cur)) return roleToParent.get(cur);
      const t = liveMap.get(cur);
      if (!t?.parent) return cur;
      cur = t.parent;
    }
    return cur ?? null;
  };
  for (const term of allTerminals ?? []) {
    if (!term || term.state !== "live" || !term.parent || term.address?.includes("/") || term.labels?.["hc.team.run"]) continue;
    const rootParent = rootOf(term.parent);
    const bucket = ensure(rootParent);
    bucket.subs.push(term);
    bucket.subCount++;
    if (term.status === "working") bucket.workingCount++;
    else if (term.status === "blocked") {
      bucket.blockedCount++;
      bucket.needsHumanCount++;
    }
  }
  if (serversByTerminal && typeof serversByTerminal === "object") {
    for (const [addr, list] of Object.entries(serversByTerminal)) {
      if (!Array.isArray(list) || !list.length) continue;
      const ownerTerm = liveMap.get(addr) ?? (liveByAddr instanceof Map ? liveByAddr.get(addr) : null);
      if (!ownerTerm) continue;
      // Attach listening servers owned by a PO, a sub-session, or a team role to the PO's Runs bucket.
      const isAgentOrChild = Boolean(ownerTerm.parent || ownerTerm.program?.agent || groups.has(addr) || roleToParent.has(addr));
      if (!isAgentOrChild) continue;
      const rootParent = rootOf(addr);
      const bucket = ensure(rootParent);
      for (const srv of list) {
        if (!srv?.url || bucket.servers.some(s => s.url === srv.url)) continue;
        bucket.servers.push({ ownerAddr: addr, url: srv.url, port: srv.port ?? null, process: srv.process ?? "", cwd: srv.cwd ?? null });
        bucket.serverCount++;
      }
    }
  }
  const hasLive = parent => Boolean(parent && (!liveByAddr || liveByAddr.has(parent)));
  return [...groups.values()].sort((a, b) => {
    const rank = item => (item.parent === null ? 2 : hasLive(item.parent) ? 0 : 1);
    return rank(a) - rank(b);
  });
}

export function buildLaunchNotice({ success, output, stderr, stdout }) {
  const failedLines = [
    ...(output?.roles ?? []).filter(role => !role.sent)
      .map(role => `${role.id}: ${role.reason || "brief not sent"}${role.worktree ? " (worktree)" : ""}`),
    ...(output?.servers ?? []).filter(srv => !srv.ready && srv.reason)
      .map(srv => `${srv.id}: ${srv.reason}${srv.port ? ` (:${srv.port})` : ""}`),
  ];
  if (success) {
    if (!failedLines.length) return null;
    return { title: output?.runId ? `Launch · #${output.runId}` : "Launch warning", lines: failedLines, error: null };
  }
  const error = output?.roles
    ? "No roles were launched successfully."
    : formatValidationError(stderr, stdout);
  return { title: output?.runId ? `Launch · #${output.runId}` : null, lines: failedLines, error };
}

export function groupRuns(allTerminals) {
  const runs = new Map();
  for (const terminal of allTerminals) {
    const labels = terminal.labels;
    const runId = labels?.["hc.team.run"];
    if (terminal.state !== "live" || terminal.address.includes("/") || !runId) continue;
    if (!runs.has(runId)) runs.set(runId, {
      runId, presetId: labels["hc.team.preset"] ?? null, cwd: labels["hc.team.cwd"] ?? null,
      parent: labels["hc.team.parent"] ?? null, roles: [], servers: [],
    });
    const run = runs.get(runId);
    const role = labels["hc.team.role"], server = labels["hc.team.server"];
    const task = parseTask(labels["hc.team.task"]);
    const title = liveTitle(terminal);
    const row = {
      address: terminal.address, status: terminal.status ?? null, last: parseLast(labels["hc.team.last"]),
      ...(task ? { task } : {}),
      ...(title ? { title } : {}),
    };
    if (role) run.roles.push({ id: role, ...row });
    else if (server) run.servers.push({ id: server, ...row });
  }
  return [...runs.values()];
}

export function availableParents(activeSpace, allPanes, allTerminals) {
  if (!activeSpace) return [];
  const tabs = new Set(activeSpace.tabs.map(tab => tab.id));
  const paneByAddress = new Map(allPanes.filter(pane => pane.terminal).map(pane => [pane.terminal, pane]));
  const live = allTerminals.filter(terminal => terminal.state === "live");
  const byAddress = new Map(live.map(terminal => [terminal.address, terminal]));
  // Parked agents without their own layout labels still belong to their parent's space.
  function inSpace(terminal) {
    const seen = new Set();
    while (terminal && !seen.has(terminal.address)) {
      seen.add(terminal.address);
      const pane = paneByAddress.get(terminal.address);
      if (pane) return tabs.has(pane.tab);
      const label = terminal.labels?.["herdr.space"];
      if (label) {
        const slash = terminal.address.indexOf("/");
        return (slash === -1 ? label : terminal.address.slice(0, slash + 1) + label) === activeSpace.id;
      }
      terminal = byAddress.get(terminal.parent);
    }
    return false;
  }
  return live.filter(terminal => terminal.program?.agent && !terminal.program.shell && inSpace(terminal));
}

export function pickFocusedParent(activeSpace, allPanes, allTerminals, focusedInfo) {
  const candidates = availableParents(activeSpace, allPanes, allTerminals);
  const localFocus = !focusedInfo?.space || focusedInfo.space === activeSpace?.id;
  if (localFocus && focusedInfo) {
    const pane = focusedInfo.pane ? allPanes.find(p => p.pane === focusedInfo.pane) : null;
    for (const addr of [focusedInfo.shown, focusedInfo.terminal, focusedInfo.agent, pane?.terminal]) {
      if (addr && candidates.some(terminal => terminal.address === addr)) return addr;
    }
  }
  const activeTab = activeSpace?.tabs?.find(tab => tab.active);
  if (activeTab) {
    const activePane = allPanes.find(p => p.tab === activeTab.id && p.focused);
    if (activePane?.terminal && candidates.some(terminal => terminal.address === activePane.terminal)) {
      return activePane.terminal;
    }
  }
  return null;
}

export function pickDefaultParent(activeSpace, allPanes, allTerminals, focusedInfo, fallback = null) {
  const candidates = availableParents(activeSpace, allPanes, allTerminals);
  return pickFocusedParent(activeSpace, allPanes, allTerminals, focusedInfo)
    || (fallback && candidates.find(terminal => terminal.address === fallback)?.address)
    || candidates[0]?.address || null;
}

export function resolveSpaceCwd(space, allPanes, focusedInfo) {
  if (!space || space.machine || space.id.includes("/")) return null;
  const tab = space.tabs.find(tab => tab.active);
  const panes = tab ? allPanes.filter(pane => pane.tab === tab.id) : [];
  const focusedPane = focusedInfo?.space === space.id && focusedInfo.tab === tab?.id
    ? panes.find(pane => pane.pane === focusedInfo.pane) : null;
  return (focusedPane ?? panes.find(pane => pane.focused))?.cwd
    || panes.find(pane => pane.cwd)?.cwd || space.folder || null;
}

export function overlayOf(item) {
  return item?.overlay ?? { state: item?.hasOverlay ? "docs" : "none", dir: item?.overlayDir ?? null, summary: null, docs: null, error: null };
}

export function overlayBadge(overlay) {
  const behind = overlay?.outdated ? " ↑" : "";
  if (overlay?.state === "docs") return { label: `docs${behind}`, tone: "muted" };
  if (overlay?.state === "config") return { label: `override ${overlay.summary?.count ?? 0}${behind}`, tone: "accent" };
  if (overlay?.state === "broken") return { label: "override ⚠", tone: "danger" };
  return null;
}

// An override version reads v<base>.<revision>: the global version it is synced with, then its own revision count.
export function overrideVersionLabel(baseVersion, version) {
  return baseVersion || version ? `v${baseVersion || "—"}.${version || "—"}` : "v—";
}

export function overlayVersionChip(overlay, globalVersion = 1) {
  if (overlay?.state !== "docs" && overlay?.state !== "config") return null;
  const label = overrideVersionLabel(overlay.baseVersion, overlay.version);
  return overlay.outdated
    ? { label, tone: "warn",
      tip: `전역 프리셋이 v${globalVersion}입니다. Update를 누르면 override 내용은 그대로 두고 v${globalVersion}.1로 맞춥니다.` }
    : { label, tone: "muted",
      tip: `전역 v${overlay.baseVersion} 기준 · 이 프로젝트 override ${overlay.version}번째 수정` };
}

export function updateProjectNoticeLines(result) {
  const stale = [...result.stale.roles.map(id => `role ${id}`), ...result.stale.servers.map(id => `server ${id}`)];
  return [
    result.changed
      ? `${overrideVersionLabel(result.previousBaseVersion, result.previousVersion)} → ${overrideVersionLabel(result.globalVersion, result.version)}`
      : `${overrideVersionLabel(result.globalVersion, result.version)} · 최신`,
    ...(stale.length ? [`전역에 없는 override: ${stale.join(", ")} · 정리하려면 hc-team update-project ${result.id} --prune`] : []),
    ...(result.orphanDocs.length ? [`역할이 없는 문서(유지): ${result.orphanDocs.join(", ")}`] : []),
  ];
}

export function overlaySummaryChips(summary, max = 6) {
  if (!summary) return [];
  const roles = summary.roles ?? {}, servers = summary.servers ?? {};
  const serverChanges = [
    ...(servers.changed ?? []).map(id => `~${id}`),
    ...(servers.added ?? []).map(id => `+${id}`),
    ...(servers.removed ?? []).map(id => `−${id}`),
  ];
  const values = [
    ...(roles.removed ?? []).map(id => `−${id}`),
    ...(roles.added ?? []).map(id => `+${id}`),
    ...(roles.changed ?? []).map(({ id, fields = [] }) => `~${id} ${fields.slice(0, 3).join(",")}${fields.length > 3 ? ",…" : ""}`),
    ...(serverChanges.length ? [`servers ${serverChanges.join(" ")}`] : []),
    ...(summary.fields ?? []),
  ];
  if (max <= 0) return [];
  return values.length <= max ? values : [...values.slice(0, max - 1), `+${values.length - max + 1}`];
}

export function overlayDocChips(docs) {
  if (!docs) return [];
  return [
    ...(docs.shared ? ["shared.md"] : []),
    ...(docs.roles?.length ? [`roles ${docs.roles.length}`] : []),
    ...(docs.tools?.length ? [`tools ${docs.tools.length}`] : []),
    ...(docs.other ? [`+${docs.other} other`] : []),
  ];
}

export function roleOverlayMark(overlay, role) {
  if (overlay?.state !== "config") return null;
  const roles = overlay.summary?.roles;
  if (roles?.added?.includes(role.id)) return { glyph: "+" };
  const changed = roles?.changed?.find(row => row.id === role.id);
  return changed ? { glyph: "~", fields: changed.fields, defaultOff: changed.fields.includes("default") && role.default === false } : null;
}

export function removedOverlayRoles(overlay) {
  return overlay?.state === "config" ? overlay.summary?.roles?.removed ?? [] : [];
}

export function defaultEditScope({ state, hasProject }) {
  return hasProject && state !== "none" ? "project" : "global";
}

export function presetSaveArgs({ scope, text, isNew, origId, origSha, overlaySha, cwd }) {
  if (scope === "project") return ["overlay", "save", origId, "--merged", "--json", text, "--cwd", cwd,
    "--expected-global-sha", origSha, ...(overlaySha ? ["--update", "--expected-sha", overlaySha] : [])];
  return ["preset", "save", "--json", text,
    ...(isNew ? [] : ["--update", "--expected-id", origId, ...(origSha ? ["--expected-sha", origSha] : [])])];
}

export function overlayRemoveArgs({ id, cwd, mode, planSha }) {
  return ["overlay", "remove", id, "--cwd", cwd, ...(mode === "config" ? ["--config-only"] : []),
    ...(planSha ? ["--yes", "--expected-plan", planSha] : []), "--json"];
}

export function sortPresets(presets, lastUsedMap = {}) {
  const lastUsed = id => Object.hasOwn(lastUsedMap, id) ? lastUsedMap[id] ?? 0 : 0;
  const rank = item => ({ config: 0, broken: 0, docs: 1, none: 2 }[overlayOf(item).state] ?? 2);
  return [...presets].sort((a, b) => rank(a) - rank(b)
    || lastUsed(b.id) - lastUsed(a.id)
    || a.name.localeCompare(b.name));
}

export function buildLaunchArgs({ presetId, cwd, parent, selectedRoles, roleCounts, task, withServers, runId, notifyParent, noPair = false, allowHarnesses = null, allowModels = null, dynamicModels = false }) {
  const roleTokens = (selectedRoles ?? []).map(id => {
    const count = Number(roleCounts?.[id] ?? 1);
    return count > 1 ? `${id}=${count}` : id;
  });
  return [
    "launch", presetId, "--json", "--cwd", cwd,
    ...(runId ? ["--run", runId] : parent ? ["--parent", parent] : ["--no-parent"]),
    ...(roleTokens.length ? ["--roles", roleTokens.join(",")] : []),
    ...(task ? [`--task=${task}`] : []), ...(withServers ? ["--with-servers"] : []),
    ...(noPair ? ["--no-pair"] : []),
    ...(allowHarnesses?.length ? ["--allow-harnesses", allowHarnesses.join(",")] : []),
    ...(allowModels?.length ? ["--allow-models", allowModels.join(",")] : []),
    ...(dynamicModels ? ["--dynamic-models"] : []),
    ...(notifyParent ? ["--notify-parent"] : []),
  ];
}

export function describeRoleCommand(command, routeError) {
  const executable = command?.[0];
  if (routeError || !executable) return {
    executable: "", name: "Unresolved", icon: null, model: "", error: routeError || "Role command is unavailable.",
  };
  const basename = executable.split(/[\\/]/).pop();
  const harness = {
    claude: ["Claude", "claude"], codex: ["Codex", "codex"], pi: ["Pi", "pi"],
    "pi-bolt": ["Pi-Bolt", "pi"],
    agy: ["Antigravity", "antigravity"],
  };
  const [name, icon] = Object.hasOwn(harness, basename) ? harness[basename] : [basename, null];
  const model = [];
  for (let i = 1; i < command.length; i++) {
    const arg = command[i];
    if (/^(?:--(?:provider|model|thinking|effort)|-m)$/.test(arg) && command[i + 1]) model.push(command[++i]);
    else if (/^--(?:provider|model|thinking|effort)=/.test(arg)) model.push(arg.slice(arg.indexOf("=") + 1));
    else if (arg.startsWith("model_reasoning_effort=")) model.push(arg.slice(arg.indexOf("=") + 1).replace(/["']/g, ""));
  }
  return { executable, name, icon, model: model.join(" · ") };
}

export function newPresetSkeleton() {
  return {
    schemaVersion: 1, id: "new-team", name: "New Team", description: "", servers: [],
    roles: [{
      id: "dev", title: "Developer", command: ["pi"], default: true, readOnly: false,
      skills: [], tools: [], owns: [], talksTo: [], checkpoints: [],
      instructions: "Implement the assigned task and report the result.",
    }],
  };
}

function sameCommand(a, b) {
  return Array.isArray(a) && Array.isArray(b) && a.length === b.length && a.every((v, i) => v === b[i]);
}

export function preparePresetForEdit(globalPreset, routes = {}) {
  const autoCommands = {};
  if (!globalPreset || typeof globalPreset !== "object" || !Array.isArray(globalPreset.roles)) {
    return { doc: globalPreset, autoCommands };
  }
  const doc = {
    ...globalPreset,
    roles: globalPreset.roles.map(role => {
      if (!role || typeof role !== "object" || !role.route || Object.hasOwn(role, "command")) return role;
      const routeCmd = Object.hasOwn(routes, role.route) ? routes[role.route]?.command : null;
      if (!Array.isArray(routeCmd)) return role;
      if (typeof role.id === "string") autoCommands[role.id] = { route: role.route, command: [...routeCmd] };
      const expanded = {};
      for (const [key, value] of Object.entries(role)) {
        expanded[key] = value;
        if (key === "route") expanded.command = [...routeCmd];
      }
      return expanded;
    }),
  };
  return { doc, autoCommands };
}

export function formatCommandInput(argv) {
  if (!Array.isArray(argv)) return "";
  if (argv.some(part => /[\r\n\t]/.test(String(part)))) return JSON.stringify(argv);
  return argv.map(part => {
    const str = String(part);
    if (!str || /[\s"'\\]/.test(str)) return JSON.stringify(str);
    return str;
  }).join(" ");
}

export function parseCommandInput(text) {
  const trimmed = String(text ?? "").trim();
  if (!trimmed) return [];
  if (trimmed.startsWith("[")) {
    try {
      const parsed = JSON.parse(trimmed);
      if (Array.isArray(parsed)) return parsed.map(String).filter(Boolean);
    } catch { /* Fall through to token parsing. */ }
  }
  const tokens = [];
  let cur = "", quote = null, escaped = false;
  for (let i = 0; i < trimmed.length; i++) {
    const ch = trimmed[i];
    if (escaped) {
      if (quote === '"') {
        if (ch === "n") cur += "\n";
        else if (ch === "r") cur += "\r";
        else if (ch === "t") cur += "\t";
        else cur += ch;
      } else {
        cur += ch;
      }
      escaped = false;
      continue;
    }
    if (ch === "\\" && quote !== "'") { escaped = true; continue; }
    if (quote) {
      if (ch === quote) quote = null;
      else cur += ch;
    } else if (ch === "'" || ch === '"') {
      quote = ch;
    } else if (/\s/.test(ch)) {
      if (cur) { tokens.push(cur); cur = ""; }
    } else {
      cur += ch;
    }
  }
  if (cur) tokens.push(cur);
  return tokens;
}

export function splitCsv(text) {
  return String(text ?? "").split(",").map(item => item.trim()).filter(Boolean);
}

export function splitLines(text) {
  return String(text ?? "").split(/\r?\n/).map(item => item.trim()).filter(Boolean);
}

const clonePresetValue = value => value === undefined ? undefined : JSON.parse(JSON.stringify(value));

export function presetToFormDraft(preset, routes = {}) {
  const routeNames = Object.keys(routes).sort();
  const fallbackRoute = routeNames[0] ?? "";
  return {
    schemaVersion: 1,
    id: preset?.id ?? "new-team",
    name: preset?.name ?? "New Team",
    description: preset?.description ?? "",
    ...(preset?.po ? { po: preset.po } : {}),
    ...(preset?.preview ? { preview: clonePresetValue(preset.preview) } : {}),
    servers: (preset?.servers ?? []).map(srv => ({
      id: srv?.id ?? "web",
      commandText: formatCommandInput(srv?.command ?? []),
      cwd: srv?.cwd ?? ".",
    })),
    roles: (preset?.roles ?? []).map(role => {
      const hasCommand = Array.isArray(role?.command) && !role?.route;
      return {
        id: role?.id ?? "role",
        title: role?.title ?? "",
        mode: hasCommand ? "command" : "route",
        route: role?.route ?? fallbackRoute,
        commandText: formatCommandInput(role?.command ?? (role?.route && routes?.[role.route]?.command ? routes[role.route].command : [])),
        default: role?.default !== false,
        readOnly: Boolean(role?.readOnly),
        verify: Boolean(role?.verify),
        scalable: Boolean(role?.scalable),
        paired: role?.paired === true ? true : (typeof role?.paired === "string" && role.paired.trim() ? role.paired.trim() : false),
        worktree: Boolean(role?.worktree),
        ownServer: Boolean(role?.ownServer),
        skillsText: (role?.skills ?? []).join(", "),
        toolsText: (role?.tools ?? []).join("\n"),
        owns: [...(role?.owns ?? [])],
        after: [...(role?.after ?? [])],
        talksTo: [...(role?.talksTo ?? [])],
        checkpoints: [...(role?.checkpoints ?? [])],
        instructions: role?.instructions ?? "",
      };
    }),
  };
}

export function formDraftToPreset(draft) {
  const servers = (draft?.servers ?? []).map(srv => ({
    id: String(srv.id ?? "").trim(),
    command: parseCommandInput(srv.commandText),
    ...(String(srv.cwd ?? "").trim() && String(srv.cwd).trim() !== "." ? { cwd: String(srv.cwd).trim() } : {}),
  }));
  const roles = (draft?.roles ?? []).map(role => {
    const id = String(role.id ?? "").trim();
    const out = {
      id,
      title: String(role.title ?? "").trim(),
      ...(role.mode === "command"
        ? { command: parseCommandInput(role.commandText) }
        : { route: String(role.route ?? "").trim() }),
      default: Boolean(role.default),
      ...(role.readOnly || role.verify ? { readOnly: true } : {}),
      ...(role.verify ? { verify: true } : {}),
      ...(role.scalable ? { scalable: true } : {}),
      ...(role.paired === true ? { paired: true } : (typeof role.paired === "string" && role.paired.trim() ? { paired: role.paired.trim() } : {})),
      ...(role.worktree ? { worktree: true } : {}),
      ...(role.ownServer ? { ownServer: true } : {}),
    };
    const skills = splitCsv(role.skillsText);
    const tools = splitLines(role.toolsText);
    if (skills.length) out.skills = skills;
    if (tools.length) out.tools = tools;
    if (role.owns?.length) out.owns = [...role.owns];
    if (role.after?.length) out.after = [...role.after];
    if (role.talksTo?.length) out.talksTo = [...role.talksTo];
    if (role.checkpoints?.length) out.checkpoints = [...role.checkpoints];
    out.instructions = String(role.instructions ?? "").trim();
    return out;
  });
  return {
    schemaVersion: 1,
    id: String(draft?.id ?? "").trim(),
    name: String(draft?.name ?? "").trim(),
    ...(String(draft?.description ?? "").trim() ? { description: String(draft.description).trim() } : {}),
    ...(String(draft?.po ?? "").trim() ? { po: String(draft.po).trim() } : {}),
    ...(draft?.preview && typeof draft.preview === "object" ? { preview: clonePresetValue(draft.preview) } : {}),
    ...(servers.length ? { servers } : {}),
    roles,
  };
}

// The form normalizes optional values; only apply fields the user actually changed in Project scope.
export function projectFormPreset(original, baseline, edited) {
  const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
  const applyFields = (source, before, after) => {
    const result = clonePresetValue(source);
    for (const key of new Set([...Object.keys(before), ...Object.keys(after)])) {
      if (same(before[key], after[key])) continue;
      if (Object.hasOwn(after, key)) result[key] = clonePresetValue(after[key]);
      else delete result[key];
    }
    return result;
  };
  const result = applyFields(original, baseline, edited);
  for (const key of ["roles", "servers"]) {
    if (!Array.isArray(edited[key]) || same(baseline[key], edited[key])) continue;
    const originalRows = new Map((original[key] ?? []).map(row => [row.id, row]));
    const baselineRows = new Map((baseline[key] ?? []).map(row => [row.id, row]));
    result[key] = edited[key].map(row => originalRows.has(row.id) && baselineRows.has(row.id)
      ? applyFields(originalRows.get(row.id), baselineRows.get(row.id), row) : row);
  }
  return result;
}

export function normalizePresetFromEdit(rawText, routes = {}, autoCommands = {}) {
  let doc;
  try { doc = JSON.parse(rawText); } catch { return rawText; }
  if (!doc || typeof doc !== "object" || Array.isArray(doc) || !Array.isArray(doc.roles)) return rawText;
  doc.roles = doc.roles.map(role => {
    if (!role || typeof role !== "object" || Array.isArray(role)) return role;
    if (!Object.hasOwn(role, "route") || !Object.hasOwn(role, "command")) return role;
    const orig = typeof role.id === "string" && Object.hasOwn(autoCommands, role.id) ? autoCommands[role.id] : null;
    const routeCmd = typeof role.route === "string" && Object.hasOwn(routes, role.route) ? routes[role.route]?.command : null;
    const next = { ...role };
    if (sameCommand(role.command, orig?.command) || sameCommand(role.command, routeCmd)) delete next.command;
    else delete next.route;
    return next;
  });
  return JSON.stringify(doc, null, 2);
}

export function buildModelSyncPrompt({ request, modelsPath, routesPath }) {
  const trimmed = String(request ?? "").trim();
  if (!trimmed) return null;
  return [
    `[hc-team model sync] 요청: ${trimmed}`,
    `대상 파일:`,
    `- 수집된 모델 프로파일: ${modelsPath || "~/.herdr/hj-team/_models.md"}`,
    `- 공통 역할 모델 라우팅: ${routesPath || "~/.herdr/hj-team/_routes.json"}`,
    `절차:`,
    `1. 로컬 CLI(pi --list-models, agy models, claude/codex --help 등)로 실제 사용 가능한 모델과 플래그를 확인한다.`,
    `2. 웹 검색으로 최신 커뮤니티 평가·강점·약점을 날짜와 함께 조사해 _models.md에 추가 또는 갱신한다.`,
    `3. 공통 역할 라우팅(_routes.json) 변경이 필요하면 models 카탈로그와 route별 command·fallbacks의 이전->이후 변경안 및 영향 역할(hc-team routes)을 제안하고, 승인 후 hc-team routes save로 저장한다.`,
  ].join("\n");
}

export function buildPresetEditPrompt({ presetId, presetName, presetsDir, overlayDir, request, scope = "global", projectRoot, overlayState = "none", overlayError }) {
  const trimmed = String(request ?? "").trim();
  if (!trimmed || !presetId || !presetsDir || (scope === "project" && !projectRoot)) return null;
  const globalPath = `${presetsDir.replace(/\/+$/, "")}/${presetId}.json`;
  const dir = overlayDir || (projectRoot ? `${projectRoot.replace(/\/+$/, "")}/docs/agent-presets/${presetId}` : null);
  const quote = value => "'" + value.replace(/'/g, "'\\''") + "'";
  // Each agent command may run in a fresh shell with a different global store.
  const cli = `HERDR_MOD_HJ_TEAM_DIR=${quote(presetsDir)} hc-team`;
  const cwd = projectRoot ? quote(projectRoot) : null;
  const name = presetName ? `${presetName} (${presetId})` : presetId;
  if (scope === "project") {
    const save = overlayState === "broken"
      ? `현재 preset.json이 깨져 있다: ${overlayError?.message ?? overlayError ?? "오류"}. overlay show의 overlayPreset 전체(파싱도 안 되면 파일 원문)를 읽어 오류와 요청 부분만 고친 전체 객체를 \`${cli} overlay save ${presetId} --cwd ${cwd} --stdin --update --expected-sha <overlaySha>\`로 저장한다. 기존 항목을 빼지 않는다.`
      : `설정 변경(역할·서버·route·description·po·preview)은 mergedPreset 전체에서 요청한 부분만 고친 전체 JSON을 \`${cli} overlay save ${presetId} --cwd ${cwd} --merged --stdin --expected-global-sha <globalSha>\`로 저장한다. overlaySha가 null이 아니면 \`--update --expected-sha <overlaySha>\`를 덧붙인다. 저장은 preset.json 전체 교체이고 CLI가 전역과 다른 부분만 기록하므로 mergedPreset의 나머지 내용은 그대로 둬야 기존 오버라이드가 보존된다. 일부만 담은 JSON을 저장하지 않는다.`;
    return [
      `[hc-team preset edit · project] 프리셋: ${name}`,
      `요청: ${trimmed}`,
      `수정 대상: 프로젝트 오버레이 ${dir} (이 프로젝트에만 적용)${overlayState === "none" ? " · 새로 생성" : ""}`,
      `절차:`,
      `1. \`${cli} overlay show ${presetId} --cwd ${cwd} --json\`으로 mergedPreset, globalSha, overlaySha를 읽는다.`,
      `2. ${save}`,
      `3. 규칙·명령·URL·도메인 맥락은 쓸 내용이 있을 때만 ${dir}/ 아래 shared.md, roles/<role>.md, tools/에 쓴다. 쓰는 파일만 만들고, 빈 틀이나 자리표시 문구는 두지 않는다.`,
      `4. 전역 프리셋(${globalPath})은 수정하지 않는다.`,
      `5. \`${cli} overlay show ${presetId} --cwd ${cwd} --json\`의 state·summary에서 요청한 변경이 반영되고 기존 변경이 남아 있는지 확인하고, \`${cli} launch ${presetId} --cwd ${cwd} --dry-run --json\`으로 검증한다.`,
    ].join("\n");
  }
  return [
    `[hc-team preset edit · global] 프리셋: ${name}`,
    `요청: ${trimmed}`,
    `수정 대상: 전역 프리셋 ${globalPath} (모든 프로젝트에 적용)`,
    `절차:`,
    `1. \`${cli} preset list${cwd ? ` --cwd ${cwd}` : ""} --json\`에서 id가 ${presetId}인 항목의 globalPreset과 globalSha를 함께 읽는다. globalPreset 전체에서 요청한 필드만 고친 뒤 \`${cli} preset save --stdin --update --expected-id ${presetId} --expected-sha <globalSha>\`로 저장한다. 충돌하면 새 값을 다시 읽고 요청한 변경만 재적용한다.`,
    `2. 전역 프리셋에는 특정 프로젝트·브랜치·브랜드·레포 전용 스크립트·세션 메모리 의존 내용을 넣지 않는다.`,
    ...(dir && overlayState !== "none" ? [`3. 프로젝트 오버레이(${dir})는 수정하지 않는다. 저장 후 \`${cli} overlay show ${presetId} --cwd ${cwd} --json\`의 summary로 오버레이가 이번 변경을 가리는지 확인해 보고한다.`] : []),
    `${dir && overlayState !== "none" ? 4 : 3}. \`${cli} preset list${cwd ? ` --cwd ${cwd}` : ""} --json\`에서 globalPreset이 요청대로 바뀌었는지 확인한다.`,
  ].join("\n");
}

export function buildMachineSetupPrompt({ machinePath, presetsDir } = {}) {
  return [
    `[hc-team machine setup] 이 컴퓨터의 hc-team 머신별 로컬 설정을 점검하고 세팅해줘.`,
    `대상 파일:`,
    `- 머신 로컬 설정(동기화 제외): ${machinePath || "~/.config/hc-team/machine.json"}`,
    `- 전역 프리셋/라우트: ${presetsDir || "~/.herdr/hj-team"}`,
    `절차:`,
    `1. \`hc-team machine show --json\`으로 현재 라우트·프리셋이 참조하는 실행 파일과 누락 항목을 확인한다.`,
    `2. 이 컴퓨터에 실제 설치된 에이전트 바이너리 경로(claude, codex, pi, agy, hc 등)를 확인한다. 가능하면 mise/asdf 심보다 실제 설치 바이너리 경로를 우선 잡는다.`,
    `3. 비로그인 GUI(Herdr/launchd/systemd) 환경에서 필요한 필수 환경변수가 있다면 \`env\`에 기록한다.`,
    `4. \`hc-team machine save --stdin\`(또는 \`hc-team machine detect --write\`)으로 저장하고, 최소 PATH 환경(\`PATH=/usr/bin:/bin hc-team launch <preset> --dry-run --json\`)으로 정상 해석되는지 검증한다.`,
  ].join("\n");
}

export function buildOnboardingPrompt({ presetsDir, machinePath } = {}) {
  const dir = presetsDir || "~/.herdr/hj-team";
  return [
    `[hc-team onboarding] 내 환경과 워크플로우에 맞게 ${dir} 의 팀 프리셋·모델 라우팅·도구 플레이북을 초기 세팅해줘.`,
    `대상 경로:`,
    `- 사용자 팀 설정 폴더: ${dir} (_routes.json, _models.md, _tools.md, <preset>.json)`,
    `- 머신 로컬 실행 경로 설정: ${machinePath || "~/.config/hc-team/machine.json"}`,
    `절차:`,
    `1. 이 컴퓨터에 실제 설치된 에이전트 CLI(claude, codex, pi, agy 등)와 주요 로컬 도구·스킬(브라우저 QA, PR CLI, VCS 등)을 먼저 확인한다.`,
    `2. 나에게 주로 하는 작업 유형, 선호하는 에이전트·모델 조합, 자주 쓰는 CLI/스크립트를 짧게 확인한다.`,
    `3. 설치된 에이전트만으로 \`_routes.json\`(\`hc-team routes save --stdin\`)과 맞춤 프리셋(\`hc-team preset save --stdin\`), 반복 시행착오 방지용 \`_tools.md\`, 그리고 \`hc-team machine detect --write\`를 구성하고 \`--dry-run\`으로 검증한다.`,
  ].join("\n");
}

export function formatValidationError(stderr, stdout) {
  for (const output of [stderr, stdout]) {
    try {
      const error = JSON.parse(output)?.error;
      if (!error?.message) continue;
      const issues = Array.isArray(error.issues) ? error.issues : [];
      return [error.message, ...issues.map(issue => `${issue.path || "/"}: ${issue.message}`)].join("\n");
    } catch { /* Non-JSON diagnostics are used below. */ }
  }
  return stderr?.trim() || stdout?.trim() || "hc-team failed without diagnostics.";
}
